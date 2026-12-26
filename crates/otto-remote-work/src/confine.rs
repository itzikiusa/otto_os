//! Names from the other computer: a folder and the result files. Everything is
//! relative to the run's folder. A command can put anything in that folder, so
//! no link in it, or in its place, is ever followed here.

use std::ffi::{OsStr, OsString};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use otto_core::{Error, Result};
use rustix::fs::{
    chmodat, fchmod, fstat, openat, renameat, statat, unlinkat, AtFlags, Dir, FileType, Mode,
    OFlags, Stat, CWD,
};

use crate::ident::sha256_hex;
use crate::types::ResultFile;

/// Most result names one run may ask for, and files it may bring back.
pub const MAX_RESULT_NAMES: usize = 32;
pub const MAX_RESULT_FILES: usize = 200;
/// Most bytes one run may bring back.
pub const MAX_RESULT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// `a/b`, with nothing that leaves the folder: no root, no `..`, no `.git`.
/// '' and '.' are the folder itself.
pub fn relative(raw: &str) -> Result<String> {
    let bad = |why: &str| Error::Invalid(format!("'{raw}' {why}"));
    if raw.contains('\0') || raw.contains('\\') || raw.len() > 1024 {
        return Err(bad("is not a usable path"));
    }
    let mut parts = Vec::new();
    for c in Path::new(raw).components() {
        match c {
            Component::CurDir => {}
            Component::Normal(p) => {
                let p = p.to_string_lossy();
                if p.eq_ignore_ascii_case(".git") {
                    return Err(bad("is inside a .git folder"));
                }
                parts.push(p.into_owned());
            }
            _ => return Err(bad("must stay inside the folder that is sent")),
        }
    }
    Ok(parts.join("/"))
}

/// The result names of a run: files by name, `*` and `?` within one part.
pub fn result_names(raw: &[String]) -> Result<Vec<String>> {
    if raw.len() > MAX_RESULT_NAMES {
        return Err(Error::Invalid(format!(
            "name at most {MAX_RESULT_NAMES} result files (use * for several)"
        )));
    }
    let mut out = Vec::new();
    for r in raw.iter().map(|r| r.trim()).filter(|r| !r.is_empty()) {
        let name = relative(r)?;
        if name.is_empty() || r.ends_with('/') {
            return Err(Error::Invalid(format!(
                "'{r}' is a folder: name the files in it, for example {}/*",
                r.trim_end_matches('/')
            )));
        }
        if name.split('/').any(|p| p == "**") {
            return Err(Error::Invalid(format!(
                "'{r}': ** is not supported, name each folder"
            )));
        }
        if !out.contains(&name) {
            out.push(name);
        }
    }
    Ok(out)
}

fn matches(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let (mut i, mut j, mut star, mut mark) = (0, 0, None, 0);
    while j < n.len() {
        if i < p.len() && p[i] == '*' {
            star = Some(i);
            mark = j;
            i += 1;
        } else if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if let Some(s) = star {
            i = s + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

const FOLDER: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

fn is_folder(s: &Stat) -> bool {
    FileType::from_raw_mode(s.st_mode as _) == FileType::Directory
}

/// A folder a command could write to, held open. A link in its place is
/// refused, and what is opened below it is found from here, one part at a time:
/// no link is followed at any level, also when it appears in between.
struct Root {
    at: OwnedFd,
    /// Where it lies, when a folder a command closed is to be opened again.
    opening: Option<PathBuf>,
}

/// What the system says about a closed or locked file or folder.
fn closed(e: rustix::io::Errno) -> bool {
    matches!(e, rustix::io::Errno::ACCESS | rustix::io::Errno::PERM)
}

impl Root {
    fn open(dir: &Path) -> std::io::Result<Self> {
        Ok(Self {
            at: openat(CWD, dir, FOLDER, Mode::empty())?,
            opening: None,
        })
    }

    fn folder(&self, rel: &Path) -> std::io::Result<OwnedFd> {
        let mut at = self.at.try_clone()?;
        let mut path = self.opening.clone();
        for part in rel.components() {
            let part = part.as_os_str();
            let mut next = openat(&at, part, FOLDER, Mode::empty());
            if let Some(path) = &mut path {
                path.push(part);
                if next.as_ref().is_err_and(|e| closed(*e)) {
                    let_in(&at)?;
                    open_up(&at, path, part)?;
                    next = openat(&at, part, FOLDER, Mode::empty());
                }
            }
            at = next?;
        }
        Ok(at)
    }

    /// `what` for the entry `rel`, given the folder it lies in and its name.
    fn on<T>(
        &self,
        rel: &Path,
        what: impl Fn(&OwnedFd, &OsStr) -> rustix::io::Result<T>,
    ) -> std::io::Result<T> {
        let (dir, name) = self.above(rel)?;
        let mut done = what(&dir, name);
        if let (Err(e), Some(path)) = (&done, &self.opening) {
            if closed(*e) {
                let_in(&dir)?;
                unlock(&path.join(rel));
                done = what(&dir, name);
            }
        }
        Ok(done?)
    }

    /// The folder `rel` lies in, and its name there.
    fn above<'a>(&self, rel: &'a Path) -> std::io::Result<(OwnedFd, &'a OsStr)> {
        let name = rel.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
        Ok((self.folder(rel.parent().unwrap_or(Path::new("")))?, name))
    }

    fn stat(&self, rel: &Path) -> std::io::Result<Stat> {
        self.on(rel, |dir, name| {
            statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)
        })
    }

    /// A regular file, to read. Anything else (a link, a pipe) is an error.
    fn file(&self, rel: &Path) -> std::io::Result<std::fs::File> {
        let (dir, name) = self.above(rel)?;
        // A pipe would wait for its other end.
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = std::fs::File::from(openat(&dir, name, flags, Mode::empty())?);
        if file.metadata()?.is_file() {
            Ok(file)
        } else {
            Err(std::io::ErrorKind::InvalidInput.into())
        }
    }

    fn names(&self, rel: &Path) -> Vec<String> {
        let entries = self.folder(rel).and_then(|d| Ok(Dir::read_from(&d)?));
        entries
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str().ok().map(str::to_string))
            .filter(|n| n != "." && n != "..")
            .collect()
    }

    /// The regular files `names` mean.
    fn find(&self, names: &[String]) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = Vec::new();
        for name in names {
            let mut at = vec![PathBuf::new()];
            for part in name.split('/') {
                let mut next = Vec::new();
                for dir in at {
                    if part.contains(['*', '?']) {
                        let mut hits: Vec<PathBuf> = self
                            .names(&dir)
                            .into_iter()
                            .filter(|n| {
                                matches(part, n)
                                    && (part.starts_with('.') || !n.starts_with('.'))
                                    && !n.eq_ignore_ascii_case(".git")
                            })
                            .map(|n| dir.join(n))
                            .collect();
                        hits.sort();
                        next.extend(hits);
                    } else {
                        next.push(dir.join(part));
                    }
                }
                at = next;
            }
            for p in at {
                let file =
                    |s: Stat| FileType::from_raw_mode(s.st_mode as _) == FileType::RegularFile;
                if self.stat(&p).is_ok_and(file) && !found.contains(&p) {
                    found.push(p);
                }
            }
        }
        found
    }
}

/// Copy the result files of a finished run to `dest` as `0`, `1`, … and
/// describe them. The names come back in the list only, so a name never decides
/// where a file is written here.
pub fn collect(root: &Path, names: &[String], dest: &Path) -> Result<Vec<ResultFile>> {
    use std::io::Read;
    let io = |e: std::io::Error| Error::Internal(format!("result files: {e}"));
    let root = Root::open(root).map_err(io)?;
    let files = root.find(names);
    if files.len() > MAX_RESULT_FILES {
        return Err(Error::Invalid(format!(
            "{} files match the result names; the limit is {MAX_RESULT_FILES}",
            files.len()
        )));
    }
    std::fs::create_dir_all(dest).map_err(io)?;
    let mut out = Vec::new();
    let mut left = MAX_RESULT_BYTES;
    for (i, rel) in files.iter().enumerate() {
        let from = root.file(rel).map_err(io)?;
        let to = dest.join(i.to_string());
        let mut copy = std::fs::File::create(&to).map_err(io)?;
        let bytes = std::io::copy(&mut from.take(left + 1), &mut copy).map_err(io)?;
        left = left.checked_sub(bytes).ok_or_else(|| {
            Error::Invalid("the result files are larger than 2 GB together".into())
        })?;
        out.push(ResultFile {
            path: rel.to_string_lossy().into_owned(),
            bytes,
            sha256: hash_file(&to).map_err(io)?,
        });
    }
    Ok(out)
}

pub fn hash_file(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(hex::encode(hasher.finalize()));
        }
        hasher.update(&buf[..n]);
    }
}

/// Remove files earlier commands left under the result names, so that what
/// comes back is from this run (or was sent with it). Also those in a folder
/// that was closed or locked: left there they would pass for results of this run.
pub fn forget_results(root: &Path, names: &[String]) -> Result<()> {
    let mut at = Root::open(root).map_err(|e| Error::Internal(format!("job folder: {e}")))?;
    at.opening = Some(root.to_path_buf());
    for rel in at.find(names) {
        at.on(&rel, |dir, name| unlinkat(dir, name, AtFlags::empty()))
            .map_err(|e| {
                Error::Conflict(format!(
                    "the result file {} of an earlier run cannot be removed ({e}). Delete the \
                     folder under Disk space on that Mac",
                    rel.display()
                ))
            })?;
    }
    Ok(())
}

/// Move the folder `from`, which is Otto's own, to `name` in `dir`, in place of
/// whatever a command left there.
pub fn put_in_place(from: &Path, dir: &Path, name: &str) -> std::io::Result<()> {
    let to = dir.join(name);
    match look_at(&to) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
        Ok(m) if m.is_dir() => remove_tree(&to)?,
        Ok(_) => {
            unlock(&to);
            unlinkat(&Root::open(dir)?.at, name, AtFlags::empty())?;
        }
    }
    Ok(renameat(CWD, from, &Root::open(dir)?.at, name)?)
}

/// Make sure `dir` is a folder Otto may use: made when missing, opened up again
/// when a command closed it. A link or a file in its place is refused.
pub fn own_folder(dir: &Path) -> Result<()> {
    let io = |e: std::io::Error| Error::Internal(format!("job folder: {e}"));
    match look_at(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(dir).map_err(io)
        }
        Err(e) => Err(io(e)),
        Ok(m) if !m.is_dir() => Err(Error::Conflict(
            "the folder for these files was replaced by something else. Delete it in Settings > \
             Remote computers on that Mac"
                .into(),
        )),
        Ok(_) => {
            let (parent, name) = dir.parent().zip(dir.file_name()).ok_or_else(|| {
                Error::Internal(format!("job folder: {} is not one", dir.display()))
            })?;
            open_up(&Root::open(parent).map_err(io)?.at, dir, name).map_err(io)
        }
    }
}

/// Make sure `dir` is a folder of Otto's that only this person can enter.
pub fn private_folder(dir: &Path) -> Result<()> {
    own_folder(dir)?;
    // Made just now it has the usual mode, which lets others read.
    let io = |e: std::io::Error| Error::Internal(format!("job folder: {e}"));
    let (parent, name) = dir
        .parent()
        .zip(dir.file_name())
        .ok_or_else(|| io(std::io::ErrorKind::InvalidInput.into()))?;
    open_up(&Root::open(parent).map_err(io)?.at, dir, name).map_err(io)
}

/// Let the owner change the folder `name` in `parent` (`path` is both).
fn open_up(parent: &OwnedFd, path: &Path, name: &OsStr) -> std::io::Result<()> {
    unlock(path);
    // Where the system can: never through a link that came in between.
    let how = if cfg!(target_os = "macos") {
        AtFlags::SYMLINK_NOFOLLOW
    } else {
        AtFlags::empty()
    };
    Ok(chmodat(parent, name, Mode::RWXU, how)?)
}

/// The same for a folder that is open already.
fn let_in(dir: &OwnedFd) -> std::io::Result<()> {
    unlock_open(dir);
    let mode = Mode::from_raw_mode(fstat(dir)?.st_mode);
    Ok(fchmod(dir, mode | Mode::RWXU)?)
}

/// What `path` is, a link itself. An access list can forbid even this.
fn look_at(path: &Path) -> std::io::Result<std::fs::Metadata> {
    std::fs::symlink_metadata(path).or_else(|e| {
        if e.kind() != std::io::ErrorKind::PermissionDenied {
            return Err(e);
        }
        unlock(path);
        std::fs::symlink_metadata(path)
    })
}

/// Take off the "locked" flag (`chflags uchg`) and the access list
/// (`chmod +a`): both stop even the owner. Of a link, its own.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn unlock(path: &Path) {
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return;
    };
    // SAFETY: `path` ends with NUL and outlives the calls; the rest is as
    // `no_list` promises.
    unsafe {
        // The flag first: a locked file keeps its list.
        libc::lchflags(path.as_ptr(), 0);
        no_list(|what, none, size| {
            libc::setattrlist(path.as_ptr(), what, none, size, libc::FSOPT_NOFOLLOW);
        });
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn unlock_open(dir: &OwnedFd) {
    use std::os::fd::AsRawFd;
    // SAFETY: `dir` is open during the calls; the rest is as `no_list` promises.
    unsafe {
        libc::fchflags(dir.as_raw_fd(), 0);
        no_list(|what, none, size| {
            libc::fsetattrlist(dir.as_raw_fd(), what, none, size, 0);
        });
    }
}

/// Calls `set` with an access list that is none: the attribute's name, its
/// value and the size of that, valid during the call.
#[cfg(target_os = "macos")]
fn no_list(set: impl FnOnce(*mut std::ffi::c_void, *mut std::ffi::c_void, usize)) {
    /// The attribute `ATTR_CMN_EXTENDED_SECURITY` as <sys/attr.h> and
    /// <sys/kauth.h> lay it out: where the data is, then the data.
    #[repr(C)]
    struct NoList {
        offset: i32,
        length: u32,
        magic: u32,
        owner_and_group: [u8; 32],
        entries: u32,
        flags: u32,
    }
    // `acl_set_link_np` would do, but it asks what the file is first, and the
    // list may forbid that.
    let mut what = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_EXTENDED_SECURITY,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut none = NoList {
        offset: 8,
        length: 44,
        magic: 0x012c_c16d,
        owner_and_group: [0; 32],
        entries: u32::MAX, // KAUTH_FILESEC_NOACL
        flags: 0,
    };
    set(
        std::ptr::from_mut(&mut what).cast(),
        std::ptr::from_mut(&mut none).cast(),
        std::mem::size_of::<NoList>(),
    );
}

#[cfg(not(target_os = "macos"))]
fn unlock(_path: &Path) {}
#[cfg(not(target_os = "macos"))]
fn unlock_open(_dir: &OwnedFd) {}

/// Folders deeper than this are not entered: each level holds one open.
const MAX_DEPTH: usize = 256;

/// Every entry below `dir`, a folder before what is in it. Links are shown, not
/// followed. `see` gets the open folder an entry is in, its path, its name.
/// `open`: an access list that hides an entry is taken off.
fn walk(
    dir: &Path,
    open: bool,
    see: &mut dyn FnMut(&OwnedFd, &Path, &OsStr, &Stat),
) -> std::io::Result<()> {
    struct Level {
        at: OwnedFd,
        path: PathBuf,
        folders: Vec<OsString>,
    }
    let mut enter = |at: OwnedFd, path: PathBuf| {
        let mut folders = Vec::new();
        for e in Dir::read_from(&at).into_iter().flatten().flatten() {
            let name = OsStr::from_bytes(e.file_name().to_bytes());
            if name == "." || name == ".." {
                continue;
            }
            let look = || statat(&at, name, AtFlags::SYMLINK_NOFOLLOW);
            let Ok(stat) = look().or_else(|e| {
                if !open {
                    return Err(e);
                }
                unlock(&path.join(name));
                look()
            }) else {
                continue;
            };
            see(&at, &path.join(name), name, &stat);
            if is_folder(&stat) {
                folders.push(name.to_owned());
            }
        }
        Level { at, path, folders }
    };
    let mut levels = vec![enter(Root::open(dir)?.at, dir.to_path_buf())];
    while let Some(level) = levels.last_mut() {
        let Some(name) = level.folders.pop() else {
            levels.pop();
            continue;
        };
        let next = openat(&level.at, &name, FOLDER, Mode::empty());
        let path = level.path.join(&name);
        if let (Ok(next), true) = (next, levels.len() < MAX_DEPTH) {
            levels.push(enter(next, path));
        }
    }
    Ok(())
}

/// Delete a folder, also one with read-only folders in it (Go's module cache
/// is) or locked files. Links are removed, not followed.
#[allow(clippy::disallowed_methods)] // on the blocking pool
pub fn remove_tree(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) if e.kind() != std::io::ErrorKind::PermissionDenied => return Err(e),
        Ok(()) => return Ok(()),
        Err(_) => {}
    }
    open_tree(dir)?;
    std::fs::remove_dir_all(dir)
}

/// Open up a folder and all that is in it again, whatever a command closed or
/// locked. Of links, their own locks.
pub fn open_tree(dir: &Path) -> std::io::Result<()> {
    if let Some((parent, name)) = dir.parent().zip(dir.file_name()) {
        if look_at(dir)?.is_dir() {
            open_up(&Root::open(parent)?.at, dir, name)?;
        }
    }
    walk(dir, true, &mut |at, path, name, stat| {
        if is_folder(stat) {
            let _ = open_up(at, path, name);
        } else {
            unlock(path);
        }
    })
}

/// The bytes under `dir` (links are not followed).
#[allow(clippy::unnecessary_cast)] // the types differ between systems
pub fn dir_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    let _ = walk(dir, false, &mut |_, _, _, stat| {
        if !is_folder(stat) {
            total = total.saturating_add(stat.st_blocks as u64 * 512);
        }
    });
    total
}

/// An id a computer chose: it becomes a folder name here.
pub fn check_id(id: &str) -> Result<()> {
    if (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Ok(())
    } else {
        Err(Error::Invalid("not a usable id".into()))
    }
}

pub fn check_hex(s: &str, lens: &[usize]) -> Result<()> {
    if lens.contains(&s.len()) && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(())
    } else {
        Err(Error::Invalid("not a usable id".into()))
    }
}

/// The folder key of a repository: its path on the Mac that sends it.
pub fn repo_key(root: &Path) -> String {
    sha256_hex(root.to_string_lossy().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_never_leaves_the_folder() {
        assert_eq!(relative("ui/src").unwrap(), "ui/src");
        assert_eq!(relative("./ui//src/").unwrap(), "ui/src");
        assert_eq!(relative("").unwrap(), "");
        for bad in [
            "/etc",
            "../x",
            "ui/../../x",
            "a/.git/config",
            ".GIT",
            "a\0b",
            "a\\b",
        ] {
            assert!(relative(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn result_names_are_files() {
        let names = |v: &[&str]| result_names(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(
            names(&["out.txt", " dist/*.js ", "", "out.txt"]).unwrap(),
            ["out.txt", "dist/*.js"]
        );
        for bad in ["dist/", ".", "../x", "/etc/passwd", "a/**/b"] {
            assert!(names(&[bad]).is_err(), "{bad}");
        }
        let many: Vec<String> = (0..=MAX_RESULT_NAMES).map(|i| i.to_string()).collect();
        assert!(result_names(&many).is_err());
    }

    #[test]
    fn stars_match_within_one_name() {
        for (p, n, want) in [
            ("*", "a", true),
            ("*.js", "app.js", true),
            ("*.js", "app.jsx", false),
            ("a?c", "abc", true),
            ("a*b*c", "axxbyyc", true),
            ("a*b*c", "axxbyy", false),
        ] {
            assert_eq!(matches(p, n), want, "{p} {n}");
        }
    }

    #[test]
    fn only_named_real_files_come_back() {
        let tmp = tempfile::tempdir().unwrap();
        let (root, dest) = (tmp.path().join("src"), tmp.path().join("res"));
        std::fs::create_dir_all(root.join("dist/deep")).unwrap();
        std::fs::write(tmp.path().join("outside"), "secret").unwrap();
        for f in [
            "dist/a.js",
            "dist/b.js",
            "dist/c.css",
            "dist/.hidden.js",
            "dist/deep/d.js",
        ] {
            std::fs::write(root.join(f), f).unwrap();
        }
        std::os::unix::fs::symlink(tmp.path().join("outside"), root.join("dist/z.js")).unwrap();
        std::os::unix::fs::symlink(tmp.path(), root.join("up")).unwrap();
        let names = [
            "dist/*.js",
            "up/outside",
            "dist/a.js",
            "dist/deep",
            "missing",
        ]
        .map(String::from);
        let got = collect(&root, &names, &dest).unwrap();
        let paths: Vec<&str> = got.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            ["dist/a.js", "dist/b.js"],
            "no link, no folder, no dot file"
        );
        assert_eq!(
            std::fs::read_to_string(dest.join("1")).unwrap(),
            "dist/b.js"
        );
        assert_eq!(got[0].sha256, sha256_hex(b"dist/a.js"));
        assert_eq!(got[0].bytes, 9);
    }

    /// What a command could do: put a link where its folder was.
    #[test]
    fn a_link_in_place_of_the_folder_is_refused_and_nothing_behind_it_is_touched() {
        let tmp = tempfile::tempdir().unwrap();
        let (home, src) = (tmp.path().join("ssh"), tmp.path().join("src"));
        std::fs::create_dir_all(home.join("deep")).unwrap();
        std::fs::write(home.join("id"), "PRIVATE").unwrap();
        std::fs::write(home.join("deep/id"), "PRIVATE").unwrap();
        std::os::unix::fs::symlink(&home, &src).unwrap();
        let names = ["id", "*", "deep/id"].map(String::from);
        let dest = tmp.path().join("res");
        assert!(collect(&src, &names, &dest).is_err());
        assert!(!dest.exists(), "nothing was copied");
        assert!(forget_results(&src, &names).is_err());
        assert!(own_folder(&src).is_err());
        assert_eq!(dir_bytes(&src), 0);
        remove_tree(&src).unwrap();
        assert!(std::fs::symlink_metadata(&src).is_err(), "the link is gone");
        assert!(home.join("id").exists() && home.join("deep/id").exists());

        // A link further down is as good as no folder.
        std::fs::create_dir_all(&src).unwrap();
        std::os::unix::fs::symlink(home.join("deep"), src.join("deep")).unwrap();
        assert!(collect(&src, &names, &dest).unwrap().is_empty());
        forget_results(&src, &names).unwrap();
        remove_tree(&src).unwrap();
        assert!(home.join("deep/id").exists());
    }

    #[test]
    fn only_a_file_is_a_result_and_a_pipe_does_not_wait() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        #[allow(clippy::disallowed_methods)] // a test fixture
        let made = std::process::Command::new("mkfifo")
            .arg(src.join("pipe"))
            .status()
            .unwrap();
        assert!(made.success());
        let got = collect(&src, &["pipe".into()], &tmp.path().join("res")).unwrap();
        assert!(got.is_empty());
        assert!(Root::open(&src).unwrap().file(Path::new("pipe")).is_err());
    }

    #[test]
    fn a_folder_a_command_closed_is_opened_again() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("a/src");
        own_folder(&dir).unwrap();
        std::fs::create_dir_all(dir.join("x/y")).unwrap();
        std::fs::write(dir.join("x/y/f"), "f").unwrap();
        #[cfg(target_os = "macos")]
        #[allow(clippy::disallowed_methods)] // a test fixture
        for p in ["x/y/f", "x", ""] {
            let done = std::process::Command::new("/usr/bin/chflags")
                .arg("uchg")
                .arg(dir.join(p))
                .status()
                .unwrap();
            assert!(done.success());
        }
        #[cfg(not(target_os = "macos"))]
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        own_folder(&dir).unwrap();
        std::fs::write(dir.join("new"), "n").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        own_folder(&dir).unwrap();
        assert!(dir_bytes(&dir) > 0);
        remove_tree(&dir).unwrap();
        assert!(!dir.exists());
    }

    /// `chmod -R a-w dist`, `chflags uchg dist`: the next run asks for the same
    /// names and must neither fail nor take the old files for its own.
    #[test]
    fn a_result_in_a_closed_or_locked_folder_is_forgotten() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let names = ["dist/js/*.js".to_string(), "dist/one".to_string()];
        let fill = || {
            std::fs::create_dir_all(src.join("dist/js")).unwrap();
            for f in ["dist/js/a.js", "dist/one", "dist/other"] {
                std::fs::write(src.join(f), "old").unwrap();
            }
        };
        let gone = |how: &str| {
            forget_results(&src, &names).unwrap_or_else(|e| panic!("{how}: {e}"));
            for f in ["dist/js/a.js", "dist/one"] {
                assert!(!src.join(f).exists(), "{how}: {f}");
            }
            assert!(src.join("dist/other").exists(), "{how}: only the results");
        };
        // 0o000 and 0o300 hide the names as well.
        for mode in [0o555, 0o000, 0o300, 0o444] {
            fill();
            for d in ["dist/js", "dist"] {
                std::fs::set_permissions(src.join(d), std::fs::Permissions::from_mode(mode))
                    .unwrap();
            }
            gone(&format!("{mode:o}"));
        }
        #[cfg(target_os = "macos")]
        #[allow(clippy::disallowed_methods)] // a test fixture
        for args in [
            &["/usr/bin/chflags", "uchg"][..],
            &["/bin/chmod", "+a", "everyone deny list,search,delete_child"],
        ] {
            fill();
            for p in ["dist/js/a.js", "dist/js", "dist"] {
                let done = std::process::Command::new(args[0])
                    .args(&args[1..])
                    .arg(src.join(p))
                    .status()
                    .unwrap();
                assert!(done.success());
            }
            gone(args[1]);
        }
        // A folder that is a link is no folder of ours, closed or not.
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("one"), "PRIVATE").unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o555)).unwrap();
        remove_tree(&src.join("dist")).unwrap();
        std::os::unix::fs::symlink(&home, src.join("dist")).unwrap();
        forget_results(&src, &names).unwrap();
        assert!(home.join("one").exists());
        let mode = std::fs::metadata(&home).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o555, "not opened either");
    }

    /// `chmod +a` can forbid the owner what the mode allows.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_access_list_a_command_left_stops_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("src");
        let all = "everyone deny list,search,add_file,add_subdirectory,delete_child,delete,\
                   readattr,writeattr,readextattr,writeextattr,readsecurity,writesecurity,chown";
        #[allow(clippy::disallowed_methods)] // a test fixture
        let close = |rel: &str, rule: &str| {
            let done = std::process::Command::new("/bin/chmod")
                .args(["+a", rule])
                .arg(dir.join(rel))
                .status()
                .unwrap();
            assert!(done.success(), "{rel}");
        };
        std::fs::create_dir_all(dir.join("x/y")).unwrap();
        std::fs::write(dir.join("x/y/f"), "f").unwrap();
        close("x/y/f", "everyone deny delete,read,write,writesecurity");
        for rel in ["x/y", "x", ""] {
            close(rel, all);
        }
        assert!(
            std::fs::write(dir.join("new"), "n").is_err(),
            "it is closed"
        );
        own_folder(&dir).unwrap();
        std::fs::write(dir.join("new"), "n").unwrap();
        // A result of an earlier run, made to stay.
        close("new", "everyone deny delete,write");
        #[allow(clippy::disallowed_methods)] // a test fixture
        let locked = std::process::Command::new("/usr/bin/chflags")
            .arg("uchg")
            .arg(dir.join("new"))
            .status()
            .unwrap();
        assert!(locked.success());
        forget_results(&dir, &["new".into()]).unwrap();
        assert!(!dir.join("new").exists(), "it does not pass for a new one");
        // Of a link, its own list: what it leads to keeps its one.
        let kept = tmp.path().join("kept");
        std::fs::write(&kept, "k").unwrap();
        close("../kept", "everyone deny write");
        std::os::unix::fs::symlink(&kept, dir.join("link")).unwrap();
        unlock(&dir.join("link"));
        assert!(std::fs::write(&kept, "x").is_err(), "through the link");
        close("", all);
        remove_tree(&dir).unwrap();
        assert!(std::fs::symlink_metadata(&dir).is_err());
    }

    #[test]
    fn read_only_folders_are_removed_and_links_are_not_followed() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (dir, keep) = (tmp.path().join("cache"), tmp.path().join("keep"));
        std::fs::create_dir_all(dir.join("mod/pkg")).unwrap();
        std::fs::create_dir_all(&keep).unwrap();
        std::fs::write(keep.join("f"), "x").unwrap();
        std::fs::write(dir.join("mod/pkg/f"), "x").unwrap();
        std::os::unix::fs::symlink(&keep, dir.join("link")).unwrap();
        for d in ["mod/pkg", "mod"] {
            let mode = std::fs::Permissions::from_mode(0o555);
            std::fs::set_permissions(dir.join(d), mode).unwrap();
        }
        remove_tree(&dir).unwrap();
        assert!(!dir.exists() && keep.join("f").exists());
        remove_tree(&dir).unwrap();
    }

    #[test]
    fn ids_cannot_be_paths() {
        assert!(check_id("01J8ZC3M9QK7RT5V2XBNWE4HDA").is_ok());
        for bad in ["", "../../../etc", "a/b", "short", "01J8ZC3M9Q.7RT5V2XB"] {
            assert!(check_id(bad).is_err(), "{bad}");
        }
        assert!(check_hex(&"a".repeat(40), &[40, 64]).is_ok());
        assert!(check_hex(&"A".repeat(40), &[40, 64]).is_err());
        assert!(check_hex("--upload-pack=x", &[40, 64]).is_err());
    }
}
