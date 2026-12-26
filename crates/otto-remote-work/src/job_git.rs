//! The repository a command finds: `.git` with one commit, the files of this
//! run. Versions, build scripts and Go's build info ask git for it.
//!
//! It is a copy for the command alone, made anew for every run and never read
//! by Otto: Otto's git is always told to use its own folder, which no command
//! may read or write. So nothing a command puts here (hooks, settings, other
//! object folders, attributes) ever runs or counts outside its sandbox.

use std::ffi::OsStr;
use std::path::Path;

use crate::confine;
use crate::proc::Folders;
use crate::send::RAW_ATTRIBUTES;

/// Put it in place, after the files were. Blocking. No other command and no
/// `git gc` runs in these folders meanwhile.
#[allow(clippy::disallowed_methods)] // on the blocking pool
pub fn make(dirs: &Folders, commit: &str) -> std::io::Result<()> {
    // Made where no command can put a link, then moved.
    let new = dirs.git.join("job");
    confine::remove_tree(&new)?;
    for d in ["info", "objects/pack", "refs/heads", "refs/tags"] {
        std::fs::create_dir_all(new.join(d))?;
    }
    // No branch: its name is not known here, and one that is made up could be
    // taken for the one to publish from.
    std::fs::write(new.join("HEAD"), format!("{commit}\n"))?;
    // As the files were written: otherwise line ends would count as changes.
    std::fs::write(new.join("info/attributes"), RAW_ATTRIBUTES)?;
    // "HEAD" by another name: this disk does not tell the two apart.
    let ignore_case = dirs.git.join("head").exists();
    let (version, format) = match commit.len() {
        64 => (1, "[extensions]\n\tobjectformat = sha256\n"),
        _ => (0, ""),
    };
    std::fs::write(
        new.join("config"),
        format!(
            "[core]\n\trepositoryformatversion = {version}\n\tfilemode = true\n\tbare = false\n\
             \tlogallrefupdates = true\n\tignorecase = {ignore_case}\n\
             \tprecomposeunicode = true\n[gc]\n\tauto = 0\n{format}"
        ),
    )?;
    // It knows the files as they were just written, so `git status` is quick.
    std::fs::copy(dirs.git.join("index"), new.join("index"))?;
    copy_objects(&dirs.git.join("objects"), &new.join("objects"))?;
    confine::put_in_place(&new, &dirs.src, ".git")
}

/// Copies, not links: a command may write to its own. On a Mac's disk (APFS) a
/// copy takes no space and no time until it is changed.
#[allow(clippy::disallowed_methods)] // on the blocking pool
fn copy_objects(from: &Path, to: &Path) -> std::io::Result<()> {
    let hex = |s: &OsStr| s.to_string_lossy().bytes().all(|b| b.is_ascii_hexdigit());
    for dir in std::fs::read_dir(from)? {
        let dir = dir?;
        let name = dir.file_name();
        let loose = name.len() == 2 && hex(&name);
        if !loose && name != "pack" {
            continue;
        }
        let into = to.join(&name);
        std::fs::create_dir_all(&into)?;
        for file in std::fs::read_dir(dir.path())? {
            let file = file?;
            let path = file.path();
            // Not one that is still arriving.
            let whole = if loose {
                hex(&file.file_name())
            } else {
                file.file_name().to_string_lossy().starts_with("pack-")
                    && path.extension().is_some_and(|e| e == "pack" || e == "idx")
            };
            if whole {
                std::fs::copy(&path, into.join(file.file_name()))?;
            }
        }
    }
    Ok(())
}
