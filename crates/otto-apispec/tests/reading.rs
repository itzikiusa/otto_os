//! Reading as a whole: stopping it, following it, and what it may open outside
//! the repository.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use otto_apispec::{
    read_repo, read_repo_with, ReadControl, ReadError, ReadOptions, ReadProgress, ReadStep, RepoApi,
};

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
    std::fs::write(path, text).expect("file");
}

fn small_service(root: &Path) {
    write(root, "go.mod", "module example.test/shelf\n\ngo 1.22\n");
    write(
        root,
        "main.go",
        "package main\n\nimport \"github.com/gin-gonic/gin\"\n\nfunc main() {\n\tr := gin.New()\n\tr.GET(\"/books\", func(c *gin.Context) { c.String(200, \"ok\") })\n}\n",
    );
}

#[test]
fn a_cancelled_reading_gives_nothing() {
    let dir = tempfile::tempdir().expect("temp folder");
    small_service(dir.path());
    let control = ReadControl::default();
    control.cancel.store(true, Ordering::Relaxed);
    let result = read_repo_with(dir.path(), &ReadOptions::default(), &control);
    assert!(matches!(result, Err(ReadError::Cancelled)));
}

#[test]
fn a_reading_can_be_cancelled_at_every_step() {
    let dir = tempfile::tempdir().expect("temp folder");
    small_service(dir.path());
    for at in [
        ReadStep::Listing,
        ReadStep::Reading,
        ReadStep::Assembling,
        ReadStep::Checking,
    ] {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let control = ReadControl {
            cancel,
            progress: Some(Arc::new(move |p: ReadProgress| {
                if p.step == at {
                    flag.store(true, Ordering::Relaxed);
                }
            })),
        };
        let result = read_repo_with(dir.path(), &ReadOptions::default(), &control);
        assert!(matches!(result, Err(ReadError::Cancelled)), "{at:?}");
    }
}

#[test]
fn progress_goes_through_the_steps_in_order() {
    let dir = tempfile::tempdir().expect("temp folder");
    small_service(dir.path());
    let seen: Arc<Mutex<Vec<ReadProgress>>> = Arc::default();
    let log = Arc::clone(&seen);
    let control = ReadControl {
        progress: Some(Arc::new(move |p: ReadProgress| {
            log.lock().expect("log").push(p);
        })),
        ..ReadControl::default()
    };
    let api = read_repo_with(dir.path(), &ReadOptions::default(), &control).expect("read");
    let seen = seen.lock().expect("log").clone();
    let mut steps: Vec<ReadStep> = seen.iter().map(|p| p.step).collect();
    steps.dedup();
    assert_eq!(
        steps,
        [
            ReadStep::Listing,
            ReadStep::Reading,
            ReadStep::Assembling,
            ReadStep::Checking,
        ]
    );
    for pair in seen.windows(2) {
        assert!(pair[0].files_done <= pair[1].files_done, "{pair:?}");
    }
    let last = seen.last().expect("a report");
    assert_eq!(last.files_done, api.files_scanned);
    assert!(last.files_done >= 1 && last.files_done <= last.files_total);
}

#[test]
fn a_folder_that_is_not_there_is_an_error() {
    let dir = tempfile::tempdir().expect("temp folder");
    let result = read_repo(&dir.path().join("gone"), &ReadOptions::default());
    assert!(matches!(result, Err(ReadError::Folder(_))));
}

/// A service whose module file takes `example.test/kit` from `to`.
fn service_with(root: &Path, to: &str, package: &str) -> RepoApi {
    let repo = root.join("work/service");
    write(
        &repo,
        "go.mod",
        &format!(
            "module example.test/service\n\ngo 1.22\n\nrequire example.test/kit v1.0.0\n\nreplace example.test/kit => {to}\n"
        ),
    );
    write(
        &repo,
        "main.go",
        &format!(
            "package main\n\nimport (\n\t\"example.test/{package}\"\n\t\"github.com/gin-gonic/gin\"\n)\n\nfunc main() {{\n\tr := gin.New()\n\tr.GET(\"/lamp\", func(c *gin.Context) {{ c.JSON(200, shapes.Lamp{{}}) }})\n}}\n"
        ),
    );
    read_repo(&repo, &ReadOptions::default()).expect("read")
}

const SHAPES: &str = "package shapes\n\n// Lamp is told in a private remark.\ntype Lamp struct {\n\tWatts int `json:\"watts\"` // another private remark\n}\n";

fn knows_lamp(api: &RepoApi) -> bool {
    api.spec["components"]["schemas"]["Lamp"]["properties"]["watts"]["type"] == "integer"
}

#[test]
fn a_replaced_module_beside_the_repository_gives_types_but_no_text() {
    let dir = tempfile::tempdir().expect("temp folder");
    let kit = dir.path().join("work/kit");
    write(&kit, "go.mod", "module example.test/kit\n");
    write(&kit, "shapes/shapes.go", SHAPES);
    write(&kit, "shapes/notes.txt", "a private remark in a text file");
    let api = service_with(dir.path(), "../kit", "kit/shapes");
    assert!(knows_lamp(&api), "{}", api.spec);
    let all = serde_json::to_string(&api).expect("json");
    assert!(!all.contains("private remark"), "{all}");
}

#[test]
fn a_replacement_without_a_module_or_further_away_is_not_opened() {
    let dir = tempfile::tempdir().expect("temp folder");
    write(&dir.path().join("work/kit"), "shapes/shapes.go", SHAPES);
    let api = service_with(dir.path(), "../kit", "kit/shapes");
    assert!(!knows_lamp(&api), "a folder without go.mod is no module");

    let far = dir.path().join("elsewhere/kit");
    write(&far, "go.mod", "module example.test/kit\n");
    write(&far, "shapes/shapes.go", SHAPES);
    let api = service_with(dir.path(), "../../elsewhere/kit", "kit/shapes");
    assert!(!knows_lamp(&api), "only the folder around the repository");
    assert_eq!(api.operations.len(), 1);
}

#[test]
fn a_nested_module_is_not_part_of_the_replaced_one() {
    let dir = tempfile::tempdir().expect("temp folder");
    let kit = dir.path().join("work/kit");
    write(&kit, "go.mod", "module example.test/kit\n");
    write(&kit, "shapes/go.mod", "module example.test/kit/shapes\n");
    write(&kit, "shapes/shapes.go", SHAPES);
    let api = service_with(dir.path(), "../kit", "kit/shapes");
    assert!(!knows_lamp(&api));
}

#[cfg(unix)]
#[test]
fn links_out_of_a_replaced_module_are_not_followed() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().expect("temp folder");
    let kit = dir.path().join("work/kit");
    write(&kit, "go.mod", "module example.test/kit\n");
    let away = dir.path().join("away");
    write(&away, "shapes.go", SHAPES);

    symlink(&away, kit.join("shapes")).expect("link to a folder");
    let api = service_with(dir.path(), "../kit", "kit/shapes");
    assert!(!knows_lamp(&api), "a linked folder");

    std::fs::remove_file(kit.join("shapes")).expect("remove the link");
    std::fs::create_dir(kit.join("shapes")).expect("folder");
    symlink(away.join("shapes.go"), kit.join("shapes/shapes.go")).expect("link to a file");
    let api = service_with(dir.path(), "../kit", "kit/shapes");
    assert!(!knows_lamp(&api), "a linked file");
}
