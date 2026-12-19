//! Global-shortcut registry — the ONE owner of every system-wide chord.
//!
//! Each shortcut has a stable id (`snip`, `assistant`, `clipboard`,
//! `keep-awake`, `assistant.voice`), a
//! default accelerator, and a user override persisted in
//! `<app-config>/shortcuts.json` (`{"shortcuts": {"<id>": "<accel>"}}`; an
//! empty string = disabled). Registering one id never touches another's chord —
//! this replaced snip.rs's `unregister_all()`, which assumed snip owned every
//! global shortcut in the app.
//!
//! Handlers stay thin: they route to the feature module (snip emits to one
//! window, the assistant toggles the bar panel). Business logic stays in the
//! daemon + SPA; the Rust side deliberately holds no bearer token.
//!
//! Migration: a pre-registry install kept the snip chord in `snip.json`; it is
//! read once as the `snip` override when `shortcuts.json` has none.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use std::sync::Mutex;

use crate::native::AppHandle;
use global_hotkey::{
    hotkey::HotKey as Shortcut, GlobalHotKeyEvent, GlobalHotKeyManager,
    HotKeyState as ShortcutState,
};
use serde::{Deserialize, Serialize};
thread_local! {static KEYS:std::cell::OnceCell<GlobalHotKeyManager>=const{std::cell::OnceCell::new()};}
fn change(shortcut: Shortcut, enable: bool) -> Result<(), String> {
    crate::native::on_main(|| {
        KEYS.with(|keys| {
            let manager = keys.get().ok_or("Global shortcuts unavailable")?;
            if enable {
                manager.register(shortcut)
            } else {
                manager.unregister(shortcut)
            }
            .map_err(|e| e.to_string())
        })
    })
}

/// One registrable chord.
pub struct Spec {
    pub id: &'static str,
    pub label: &'static str,
    /// Default accelerator (global-hotkey syntax); `""` = off until the user
    /// picks one.
    pub default: &'static str,
}

/// Every global shortcut Otto knows. `⌘I` stays an IN-APP chord (keys.ts) —
/// the assistant's system-wide summon is `⌥Space`. Voice is off by default
/// until the voice helper ships (a held chord would otherwise swallow ⌥Space
/// presses meant for the bar).
pub const SPECS: &[Spec] = &[
    Spec {
        id: "snip",
        label: "Take a snip",
        default: crate::snip::DEFAULT_SHORTCUT,
    },
    Spec {
        id: "assistant",
        label: "Show or hide the assistant bar",
        default: "Alt+Space",
    },
    Spec {
        id: "clipboard",
        label: "Show clipboard history",
        default: crate::clipboard::DEFAULT_SHORTCUT,
    },
    Spec {
        id: "keep-awake",
        label: "Turn keep awake on or off",
        default: crate::keep_awake::DEFAULT_SHORTCUT,
    },
    Spec {
        id: "assistant.voice",
        label: "Hold to talk to the assistant",
        default: "",
    },
];

fn spec(id: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.id == id)
}

#[derive(Serialize, Deserialize, Default)]
struct Config {
    #[serde(default)]
    shortcuts: BTreeMap<String, String>,
}

/// Legacy `snip.json` shape (pre-registry).
#[derive(Deserialize, Default)]
struct LegacySnipConfig {
    shortcut: Option<String>,
}

/// Live registrations: id → the chord currently held with the OS, plus the
/// last registration error per id (surfaced by `shortcuts_list`).
#[derive(Default)]
struct Live {
    active: HashMap<&'static str, Shortcut>,
    errors: HashMap<&'static str, String>,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);

fn with_live<R>(f: impl FnOnce(&mut Live) -> R) -> R {
    let mut guard = LIVE.lock().unwrap_or_else(|p| p.into_inner());
    f(guard.get_or_insert_with(Live::default))
}

fn load_config(app: &AppHandle) -> Config {
    app.app_data_dir()
        .and_then(|dir| read_config(&dir))
        .unwrap_or_default()
}

fn read_config(dir: &Path) -> Result<Config, String> {
    let mut cfg: Config = match fs::read(dir.join("shortcuts.json")) {
        Ok(raw) => {
            serde_json::from_slice(&raw).map_err(|e| format!("Cannot read shortcuts.json: {e}"))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
        Err(e) => return Err(format!("Cannot open shortcuts.json: {e}")),
    };
    if !cfg.shortcuts.contains_key("snip") {
        let legacy = fs::read(dir.join("snip.json"))
            .ok()
            .and_then(|raw| serde_json::from_slice::<LegacySnipConfig>(&raw).ok())
            .and_then(|c| c.shortcut);
        if let Some(accel) = legacy {
            cfg.shortcuts.insert("snip".into(), accel);
        }
    }
    Ok(cfg)
}

/// The accelerator an id should hold: the user's override, else the default.
pub fn accel_for(app: &AppHandle, id: &str) -> String {
    let Some(s) = spec(id) else {
        return String::new();
    };
    load_config(app)
        .shortcuts
        .get(id)
        .cloned()
        .unwrap_or_else(|| s.default.to_string())
}

/// Route a fired chord to its feature. Kept tiny: every branch just hands off.
fn dispatch(app: &AppHandle, id: &'static str, state: ShortcutState) {
    match (id, state) {
        ("snip", ShortcutState::Pressed) => crate::snip::emit_snip(app),
        ("assistant", ShortcutState::Pressed) => crate::bar::toggle(app),
        ("clipboard", ShortcutState::Pressed) => crate::clipboard::toggle(app),
        ("keep-awake", ShortcutState::Pressed) => crate::keep_awake::toggle(app),
        ("assistant.voice", ShortcutState::Pressed) => crate::bar::voice(app, true),
        ("assistant.voice", ShortcutState::Released) => crate::bar::voice(app, false),
        _ => {}
    }
}

fn parse(accel: &str) -> Result<Shortcut, String> {
    accel
        .parse::<Shortcut>()
        .map_err(|e| format!("invalid shortcut {accel:?}: {e}"))
}

/// (Re)bind `id` to `accel` with the OS. Empty `accel` = disable. Only this
/// id's previous chord is released; a failed new registration re-arms the old
/// one so a typo in Settings never leaves the feature without its chord.
pub fn register(_: &AppHandle, id: &str, accel: &str) -> Result<(), String> {
    crate::native::on_main(|| bind(id, accel))
}
fn bind(id: &str, accel: &str) -> Result<(), String> {
    let spec = spec(id).ok_or_else(|| format!("unknown shortcut id {id:?}"))?;
    let id: &'static str = spec.id;
    let next = if accel.trim().is_empty() {
        None
    } else {
        Some(parse(accel.trim())?)
    };

    // Two ids on one chord would make the second registration fail at the OS
    // level (or, worse, silently shadow) — refuse it with a clear message.
    if let Some(sc) = next {
        let clash = with_live(|l| {
            l.active
                .iter()
                .find(|(other, held)| **other != id && **held == sc)
                .map(|(other, _)| *other)
        });
        if let Some(other) = clash {
            let label = spec_label(other);
            return Err(format!("{accel} is already used by \"{label}\""));
        }
    }

    let prev = with_live(|l| l.active.remove(id));
    if let Some(p) = prev {
        if Some(p) == next {
            // Same chord: keep the existing registration.
            with_live(|l| {
                l.active.insert(id, p);
                l.errors.remove(id);
            });
            return Ok(());
        }
        if let Err(e) = change(p, false) {
            with_live(|l| {
                l.active.insert(id, p);
            });
            return Err(format!("Could not release the previous shortcut: {e}"));
        }
    }
    let Some(sc) = next else {
        with_live(|l| {
            l.errors.remove(id);
        });
        return Ok(());
    };

    let result = change(sc, true);
    match result {
        Ok(()) => {
            with_live(|l| {
                l.active.insert(id, sc);
                l.errors.remove(id);
            });
            Ok(())
        }
        Err(e) => {
            let msg = format!("could not register {accel:?}: {e}");
            if let Some(p) = prev {
                if change(p, true).is_ok() {
                    with_live(|l| {
                        l.active.insert(id, p);
                    });
                }
            }
            with_live(|l| {
                l.errors.insert(id, msg.clone());
            });
            Err(msg)
        }
    }
}

fn spec_label(id: &str) -> &'static str {
    spec(id).map(|s| s.label).unwrap_or("another shortcut")
}

/// Startup: arm every chord from config/defaults. Non-fatal per id — another
/// app holding a chord only disables that one feature's global trigger (the
/// in-app triggers still work) and the error shows in `shortcuts_list`.
pub fn init(app: &AppHandle) {
    KEYS.with(|keys| {
        if let Ok(manager) = GlobalHotKeyManager::new() {
            let _ = keys.set(manager);
        }
    });
    let owner = app.clone();
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
        let id = with_live(|l| {
            l.active
                .iter()
                .find(|(_, k)| k.id() == e.id())
                .map(|(&id, _)| id)
        });
        if let Some(id) = id {
            crate::panic_guard::guard("shortcut", || dispatch(&owner, id, e.state()));
        }
    }));
    for s in SPECS {
        let accel = accel_for(app, s.id);
        if let Err(e) = register(app, s.id, &accel) {
            eprintln!("shortcut {}: global shortcut unavailable: {e}", s.id);
        }
    }
}

/// Persist + arm a new chord for `id` (register first: nothing is saved
/// unless the OS accepted it).
pub fn set(app: &AppHandle, id: &str, accel: &str) -> Result<(), String> {
    update_at(&app.app_data_dir()?, id, accel, |value| {
        register(app, id, value)
    })
}

fn update_at(
    dir: &Path,
    id: &str,
    accel: &str,
    mut apply: impl FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    // The bridge orders requests within each view. Different settings windows
    // and the snip editor still share one file. Only IPC workers take this
    // lock, never the main-queue callbacks that register and fire shortcuts.
    static WRITER: Mutex<()> = Mutex::new(());
    let _guard = WRITER.lock().unwrap_or_else(|p| p.into_inner());
    let s = spec(id).ok_or_else(|| format!("unknown shortcut id {id:?}"))?;
    let mut cfg = read_config(dir)?;
    let accel = accel.trim();
    apply(accel)?;
    let prior = cfg.shortcuts.insert(id.to_string(), accel.to_string());
    if let Err(e) =
        crate::fs_atomic::write_atomic_json_pretty(&dir.join("shortcuts.json"), &cfg, None)
    {
        let reason = format!("Could not save shortcut: {e}");
        if let Err(restore) = apply(prior.as_deref().unwrap_or(s.default)) {
            return Err(format!(
                "{reason}. Could not restore the previous shortcut: {restore}"
            ));
        }
        return Err(reason);
    }
    Ok(())
}

/// One row of `shortcuts_list` (the Settings UI renders these).
#[derive(Serialize)]
pub struct ShortcutInfo {
    pub id: &'static str,
    pub label: &'static str,
    /// The configured accelerator (`""` = disabled).
    pub accel: String,
    pub default: &'static str,
    /// True when the OS accepted the registration.
    pub active: bool,
    /// Last registration failure (e.g. another app holds the chord).
    pub error: Option<String>,
}

pub fn shortcuts_list(app: AppHandle) -> Vec<ShortcutInfo> {
    SPECS
        .iter()
        .map(|s| {
            let (active, error) =
                with_live(|l| (l.active.contains_key(s.id), l.errors.get(s.id).cloned()));
            ShortcutInfo {
                id: s.id,
                label: s.label,
                accel: accel_for(&app, s.id),
                default: s.default,
                active,
                error,
            }
        })
        .collect()
}

pub fn shortcuts_set(app: AppHandle, id: String, accel: String) -> Result<(), String> {
    set(&app, &id, &accel)
}

/// Back to the built-in default for `id`.
pub fn shortcuts_reset(app: AppHandle, id: String) -> Result<(), String> {
    let s = spec(&id).ok_or_else(|| format!("unknown shortcut id {id:?}"))?;
    set(&app, s.id, s.default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_windows_update_the_same_file_without_losing_other_shortcuts() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("snip.json"), br#"{"shortcut":"Control+KeyS"}"#).unwrap();
        std::thread::scope(|scope| {
            for id in ["assistant", "keep-awake", "clipboard"] {
                let dir = &dir;
                scope.spawn(move || {
                    update_at(dir, id, "", |_| {
                        std::thread::yield_now();
                        Ok(())
                    })
                    .unwrap();
                });
            }
        });
        let cfg = read_config(&dir).unwrap();
        assert_eq!(cfg.shortcuts.len(), 4);
        assert_eq!(cfg.shortcuts["snip"], "Control+KeyS");
        assert_eq!(cfg.shortcuts["assistant"], "");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn write_error_restores_previous_binding_and_bad_config_is_preserved() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let file = dir.join("shortcuts.json");
        fs::write(&file, b"invalid").unwrap();
        assert!(update_at(&dir, "snip", "", |_| panic!("must not bind")).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"invalid");
        fs::write(&file, br#"{"shortcuts":{"snip":"Control+KeyT"}}"#).unwrap();
        let mut calls = vec![];
        let result = update_at(&dir, "snip", "", |accel| {
            calls.push(accel.to_string());
            if calls.len() == 1 {
                // A directory cannot be atomically replaced with a file.
                fs::rename(&file, dir.join("old.json")).unwrap();
                fs::create_dir(&file).unwrap();
            }
            Ok(())
        });
        assert!(result.unwrap_err().contains("Could not save"));
        assert_eq!(calls, ["", "Control+KeyT"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn specs_have_unique_ids_and_parseable_defaults() {
        let mut seen = std::collections::HashSet::new();
        for s in SPECS {
            assert!(seen.insert(s.id), "duplicate shortcut id {}", s.id);
            if !s.default.is_empty() {
                assert!(parse(s.default).is_ok(), "default for {} must parse", s.id);
            }
        }
        // The assistant's summon is ⌥Space; ⌘I stays in-app.
        assert_eq!(spec("assistant").map(|s| s.default), Some("Alt+Space"));
    }

    #[test]
    fn defaults_never_collide() {
        let parsed: Vec<Shortcut> = SPECS
            .iter()
            .filter(|s| !s.default.is_empty())
            .map(|s| parse(s.default).unwrap())
            .collect();
        for (i, a) in parsed.iter().enumerate() {
            for b in &parsed[i + 1..] {
                assert_ne!(a, b, "two default chords collide");
            }
        }
    }
}
