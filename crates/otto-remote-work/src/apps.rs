//! The apps on this Mac, for the person who chooses which of them another Mac may
//! see. Read from the disk: Otto's app need not run for it.

use std::path::{Path, PathBuf};

use otto_core::{Error, Result};

use crate::types::HostApp;

/// Where macOS and people keep apps, below `home` too. An app further down (a
/// folder of a suite) is found one level deep.
fn folders(home: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = [
        "/Applications",
        "/Applications/Utilities",
        "/System/Applications",
        "/System/Applications/Utilities",
        "/System/Cryptexes/App/System/Applications",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    all.push(home.join("Applications"));
    all
}

/// Every app, by name.
pub async fn installed(home: PathBuf) -> Result<Vec<HostApp>> {
    tokio::task::spawn_blocking(move || {
        let mut paths = vec![PathBuf::from("/System/Library/CoreServices/Finder.app")];
        for folder in folders(&home) {
            find(&folder, 1, &mut paths);
        }
        listed(&paths)
    })
    .await
    .map_err(|e| Error::Internal(format!("list the apps: {e}")))
}

fn listed(paths: &[PathBuf]) -> Vec<HostApp> {
    let mut apps: Vec<HostApp> = paths
        .iter()
        .filter_map(|p| {
            Some(HostApp {
                id: bundle_id(p)?,
                // As the person sees it in Finder.
                name: p.file_stem()?.to_string_lossy().into_owned(),
            })
        })
        .collect();
    apps.sort_by_cached_key(|a| (a.name.to_lowercase(), a.id.clone()));
    // Two copies of one app are one app to macOS.
    let mut seen = std::collections::HashSet::new();
    apps.retain(|a| seen.insert(a.id.clone()));
    apps
}

#[allow(clippy::disallowed_methods)] // on the blocking pool
fn find(folder: &Path, deeper: u8, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        let hidden = path
            .file_name()
            .is_none_or(|n| n.to_string_lossy().starts_with('.'));
        if hidden {
            continue;
        }
        if path.extension().is_some_and(|x| x == "app") {
            out.push(path);
        } else if deeper > 0 && path.is_dir() {
            find(&path, deeper - 1, out);
        }
    }
}

#[cfg(target_os = "macos")]
fn bundle_id(app: &Path) -> Option<String> {
    use core_foundation::base::TCFType;
    use core_foundation::bundle::{CFBundle, CFBundleGetIdentifier};
    use core_foundation::string::CFString;
    use core_foundation::url::CFURL;

    let bundle = CFBundle::new(CFURL::from_path(app, true)?)?;
    // SAFETY: a live bundle, which owns the string; it is null without an id.
    let id = unsafe {
        let id = CFBundleGetIdentifier(bundle.as_concrete_TypeRef());
        if id.is_null() {
            return None;
        }
        CFString::wrap_under_get_rule(id)
    };
    Some(id.to_string()).filter(|id| !id.is_empty())
}

#[cfg(not(target_os = "macos"))]
fn bundle_id(_app: &Path) -> Option<String> {
    None
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn app(path: &Path, id: Option<&str>) {
        let contents = path.join("Contents");
        std::fs::create_dir_all(&contents).unwrap();
        let id = id.map_or(String::new(), |id| {
            format!("<key>CFBundleIdentifier</key><string>{id}</string>")
        });
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict>\
             <key>CFBundlePackageType</key><string>APPL</string>{id}</dict></plist>"
        );
        std::fs::write(contents.join("Info.plist"), plist).unwrap();
    }

    #[test]
    fn apps_are_listed_once_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        app(&root.join("zebra.app"), Some("com.otto.test.z"));
        app(&root.join("Suite/Alpha.app"), Some("com.otto.test.a"));
        app(&root.join("Suite/Alpha copy.app"), Some("com.otto.test.a"));
        app(&root.join("Nameless.app"), None);
        app(&root.join(".Hidden.app"), Some("com.otto.test.h"));
        // Helpers inside an app are not apps of their own.
        app(
            &root.join("zebra.app/Contents/Helper.app"),
            Some("com.otto.test.helper"),
        );
        let mut paths = Vec::new();
        find(&root, 1, &mut paths);
        let found: Vec<(String, String)> =
            listed(&paths).into_iter().map(|a| (a.name, a.id)).collect();
        assert_eq!(
            found,
            [
                ("Alpha".to_string(), "com.otto.test.a".to_string()),
                ("zebra".to_string(), "com.otto.test.z".to_string()),
            ]
        );
    }

    #[tokio::test]
    async fn finder_is_always_one_of_them() {
        let apps = installed(PathBuf::from("/nowhere")).await.unwrap();
        assert!(apps.iter().any(|a| a.id == "com.apple.finder"));
    }
}
