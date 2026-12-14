//! Run with `cargo run --example remote_profile_probe` on macOS 14+.
//! Real hidden Wry views, in-memory HTML, no daemon or network. Only two
//! probe-specific random stores are opened, then removed by a fresh process.
use sha2::{Digest, Sha256};
use std::io::Read;
use std::process::Command;
use std::time::Duration;
use tauri::{
    webview::WebviewBuilder, AppHandle, Manager, Webview, WebviewUrl, WebviewWindowBuilder,
};

const SCHEME: &str = "otto-profile-probe";
const MARKER: &str = "otto-local-fixture";
const TIMEOUT: Duration = Duration::from_secs(8);

fn store(seed: &str, suffix: u8) -> [u8; 16] {
    let hash = Sha256::new()
        .chain_update(SCHEME)
        .chain_update(seed)
        .chain_update([suffix])
        .finalize();
    let mut id = [0u8; 16];
    id.copy_from_slice(&hash[..16]);
    // Dedicated UUID version, separate from production remote-profile IDs.
    id[6] = (id[6] & 15) | 0x40;
    id[8] = (id[8] & 63) | 0x80;
    id
}

fn url() -> WebviewUrl {
    WebviewUrl::External(format!("{SCHEME}://fixture/index.html").parse().unwrap())
}

fn eval(view: &Webview, script: &str) -> serde_json::Value {
    let (tx, rx) = std::sync::mpsc::channel();
    view.eval_with_callback(script, move |value| {
        let _ = tx.send(value);
    })
    .unwrap();
    match rx.recv_timeout(TIMEOUT) {
        Ok(raw) => serde_json::from_str(&raw).unwrap(),
        // A newly constructed view can still replace its blank document.
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) if script == "document.title" => {
            serde_json::Value::Null
        }
        Err(err) => panic!("JS callback failed on {}: {err}", view.label()),
    }
}

fn check(view: &Webview, expected: &str, write: Option<&str>) {
    for _ in 0..100 {
        if eval(view, "document.title") == "Profile fixture" {
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    assert_eq!(eval(view, "document.title"), "Profile fixture");
    let read = format!("localStorage.getItem('{MARKER}') || 'empty'");
    assert_eq!(eval(view, &read), expected, "{}", view.label());
    if let Some(value) = write {
        eval(
            view,
            &format!("localStorage.setItem('{MARKER}', '{value}'); true"),
        );
        assert_eq!(eval(view, &read), value);
    }
    println!("{} read={expected} write={write:?}", view.label());
}

fn child(host: &Webview, label: &str, id: Option<[u8; 16]>) -> Webview {
    let builder = WebviewBuilder::new(label, url());
    let builder = match id {
        Some(id) => builder.data_store_identifier(id),
        None => builder.incognito(true),
    };
    let view = host
        .window()
        .add_child(
            builder,
            tauri::LogicalPosition::new(0., 0.),
            tauri::LogicalSize::new(320., 240.),
        )
        .unwrap();
    assert_eq!(view.window().label(), host.label());
    view
}

fn phase(app: &AppHandle, seed: &str, step: &str) {
    let a = store(seed, b'a');
    let b = store(seed, b'b');
    assert_ne!(a, b);
    if step == "cleanup" || step == "forget" {
        let remove = |id| tauri::async_runtime::block_on(app.remove_data_store(id));
        let result = remove(a);
        if step == "cleanup" {
            remove(b).expect("remove alternate fixture");
        }
        result.expect("remove primary fixture");
        println!("remove_data_store succeeded");
        if step == "cleanup" {
            return;
        }
    }
    let host = app.get_webview("host").unwrap();
    check(&host, "empty", Some("host"));
    let seed_data = step == "seed";
    let primary = if seed_data {
        WebviewWindowBuilder::new(app, "primary", url())
            .data_store_identifier(a)
            .visible(false)
            .focused(false)
            .build()
            .unwrap();
        app.get_webview("primary").unwrap()
    } else {
        child(&host, "primary", Some(a))
    };
    check(
        &primary,
        if step == "verify" { "primary" } else { "empty" },
        seed_data.then_some("primary"),
    );
    let alternate = child(&host, "alternate", Some(b));
    check(
        &alternate,
        if seed_data { "empty" } else { "alternate" },
        seed_data.then_some("alternate"),
    );
    let private = child(&host, "private", None);
    check(&private, "empty", Some("private"));
    check(&host, "host", None);
    check(
        &primary,
        if step == "forget" { "empty" } else { "primary" },
        None,
    );
    check(&alternate, "alternate", None);
    // Leave the event loop live while WebKit flushes the seeded website data.
    if seed_data {
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn worker(seed: String, step: String) {
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = format!("com.otto.profile-probe-{seed}");
    tauri::Builder::<tauri::Wry>::default()
        .register_uri_scheme_protocol(SCHEME, |_, _| {
            tauri::http::Response::builder()
                .header("Content-Type", "text/html")
                .header("Content-Security-Policy", "default-src 'none'")
                .body(b"<!doctype html><title>Profile fixture</title>".to_vec())
                .unwrap()
        })
        .setup(move |app| {
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            WebviewWindowBuilder::new(app, "host", url())
                .incognito(true)
                .visible(false)
                .focused(false)
                .build()?;
            let app = app.handle().clone();
            std::thread::spawn(move || {
                println!("phase={step} pid={}", std::process::id());
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    phase(&app, &seed, &step)
                }));
                app.exit(i32::from(outcome.is_err()));
            });
            Ok(())
        })
        .run(context)
        .unwrap();
}

fn main() {
    assert!(objc2::available!(macos = 14.0), "requires macOS 14+");
    if let Some(seed) = std::env::args().nth(1) {
        assert_eq!(seed.len(), 32);
        assert!(seed.bytes().all(|b| b.is_ascii_hexdigit()));
        worker(seed, std::env::args().nth(2).unwrap());
        return;
    }
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut bytes)
        .unwrap();
    let seed = uuid::Uuid::from_bytes(bytes).simple().to_string();
    let launch = |step: &str| {
        Command::new(std::env::current_exe().unwrap())
            .args([seed.as_str(), step])
            .status()
            .unwrap()
            .success()
    };
    let passed = launch("seed") && launch("verify") && launch("forget");
    assert!(launch("cleanup"), "fixture cleanup failed");
    assert!(passed, "profile checks failed");
    println!("PASS independent processes, window to child, private and alternate isolation, targeted removal");
}
