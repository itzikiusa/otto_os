use std::io::{Cursor, Write};

use zip::write::SimpleFileOptions;

use super::*;

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in entries {
        writer
            .start_file(*name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[allow(clippy::disallowed_methods)] // Synchronous tests over a temporary directory.
fn mockup_count(root: &Path) -> usize {
    fs::read_dir(root.join("Mockups")).unwrap().count()
}

#[test]
fn nested_pages_and_assets_never_become_scratch_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let data = zip(&[
        ("Review/ui/page 2.HTM", b"<h1>Second</h1>"),
        ("Review/index.html", b"<a href='ui/page 2.HTM'>Page</a>"),
        ("Review/ui/index.html", b"Other home"),
        ("Review/art/mark.png", &[0, 1, 255]),
        ("Review/.DS_Store", b"skip"),
        ("__MACOSX/._page.htm", b"skip"),
        ("Review/run.sh", b"skip"),
    ]);
    let item = save(&root, "Designs.zip", &data).unwrap();
    assert_eq!(item.entry, "Review/index.html");
    assert_eq!(item.pages.len(), 3);
    assert_eq!(item.skipped, 3);
    assert_eq!(item.assets, ["Review/art/mark.png"]);
    let read = |key: &str| archive::member(existing(&root, &item.path).unwrap(), &item.path, key);
    assert_eq!(read("Review/ui/page 2.HTM").unwrap(), b"<h1>Second</h1>");
    assert_eq!(read("Review/art/mark.png").unwrap(), [0, 1, 255]);
    for forbidden in [
        "Review/run.sh",
        "__MACOSX/._page.htm",
        "Review/../index.html",
        "absent.htm",
    ] {
        assert!(read(forbidden).is_err());
    }
    assert_eq!(fs::read(root.join(item.path)).unwrap(), data);
    assert_eq!(mockup_count(&root), 1);
}

#[test]
fn hundred_page_import_stays_one_file_and_never_overwrites() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let names: Vec<_> = (0..100).map(|n| format!("sub/{n}.html")).collect();
    let data = zip(&names
        .iter()
        .map(|n| (n.as_str(), b"hello".as_slice()))
        .collect::<Vec<_>>());
    let first = save(root, "Study.zip", &data).unwrap();
    assert_eq!(first.pages.len(), 100);
    assert_eq!(mockup_count(root), 1);
    let other = save(root, "Study.zip", &zip(&[("home.html", b"new")])).unwrap();
    assert_eq!(other.path, "Mockups/Study (2).zip");
    assert_eq!(fs::read(root.join(first.path)).unwrap(), data);
    let html = save(root, "Single.htm", b"<h2>Hello</h2>").unwrap();
    assert_eq!(html.pages, [""]);
    assert_eq!(fs::read(root.join(html.path)).unwrap(), b"<h2>Hello</h2>");
}

#[test]
fn rejects_unsafe_names_bad_zips_and_oversize_content_before_publishing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for name in [
        "../file.htm",
        "child/file.htm",
        ".page.html",
        "open.exe",
        "a\\b.html",
        "/home.zip",
    ] {
        assert!(save(root, name, b"no").is_err());
    }
    let mut linked = zip::ZipWriter::new(Cursor::new(Vec::new()));
    linked
        .add_symlink("link.html", "/outside", SimpleFileOptions::default())
        .unwrap();
    for bytes in [
        b"broken".to_vec(),
        linked.finish().unwrap().into_inner(),
        zip(&[("readme.txt", b"no pages")]),
        zip(&[("a.html", b"good"), ("../outside.txt", b"x")]),
        zip(&[("a.html", &[255])]),
        zip(&[("a.html", b"a"), ("A.HTML", b"b")]),
        zip(&[("large.html", &vec![b'x'; MAX_FILE_BYTES + 1])]),
    ] {
        assert!(save(root, "no.zip", &bytes).is_err());
    }
    assert!(limited(&b"liar"[..], 3).is_err());
    assert!(!root.join("Mockups").exists());
}

#[cfg(unix)]
#[test]
fn links_cannot_redirect_reads_or_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("page.htm"), b"private").unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("Mockups")).unwrap();
    assert!(existing(&root, "Mockups/page.htm").is_err());
    assert!(save(&root, "fake.htm", b"wrong place").is_err());
    assert!(!outside.path().join("fake.htm").exists());
}
