//! Where the files of the other computers lie: `~/.otto/rw/<8 characters>`, one
//! folder per computer and repository, with a short name inside for each part.
//!
//! Short and without a space, unlike Otto's data folder: `make` splits
//! `$(CURDIR)` at spaces, `#!` takes no interpreter with one in its path, and a
//! socket file must fit in 104 bytes with `TMPDIR` in front.
//!
//! The name is the start of a hash. Whose a folder is stands in its file `of`,
//! which is there from the first moment on, so two computers whose names begin
//! alike never share one.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use otto_core::{Error, Result};

use crate::confine;
use crate::ident::sha256_hex;
use crate::proc::Folders;

const NAME: usize = 8;
/// Being made. Never a name: those are hex.
const NEW: &str = "new";

/// One folder of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub client: String,
    pub repo: String,
    pub base: PathBuf,
}

pub struct Places {
    root: PathBuf,
    /// Held while a folder is made.
    making: Mutex<()>,
}

fn real(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap_or(path)
}

impl Places {
    /// The Otto of this person uses their home folder. One with a data folder
    /// elsewhere (a test, a second one) stays inside that. Both paths are real
    /// ones: Seatbelt compares those.
    pub fn new(data_dir: &Path, home: &Path) -> Self {
        let home = real(home.to_path_buf());
        let usual = real(home.join("Library/Application Support/Otto"));
        let root = if data_dir == usual {
            real(home.join(".otto")).join("rw")
        } else {
            data_dir.join("rw")
        };
        Self {
            root,
            making: Mutex::default(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn at(&self, name: &str) -> Option<Place> {
        let base = self.root.join(name);
        let of = std::fs::read_to_string(base.join("of")).ok()?;
        let (client, repo) = of.trim_end().split_once('\n')?;
        Some(Place {
            client: client.into(),
            repo: repo.into(),
            base,
        })
    }

    /// Every folder here. Anything Otto did not make is left out, and alone.
    pub fn all(&self) -> Vec<Place> {
        crate::worker::sub_folders(&self.root)
            .iter()
            .filter(|n| *n != NEW)
            .filter_map(|n| self.at(n))
            .collect()
    }

    pub fn find(&self, client: &str, repo: &str) -> Option<Folders> {
        self.all()
            .into_iter()
            .find(|p| p.client == client && p.repo == repo)
            .map(|p| Folders::at(p.base))
    }

    /// The folder of `repo` of `client`, made when there is none.
    pub fn make(&self, client: &str, repo: &str) -> Result<Folders> {
        self.make_named(client, repo, |n| {
            sha256_hex(format!("{client}\n{repo}\n{n}").as_bytes())[..NAME].to_string()
        })
    }

    /// `name` gives the names to try, one after the other.
    fn make_named(
        &self,
        client: &str,
        repo: &str,
        name: impl Fn(u32) -> String,
    ) -> Result<Folders> {
        let io = |e: std::io::Error| Error::Internal(format!("project folder: {e}"));
        let _making = self.making.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(have) = self.find(client, repo) {
            return Ok(have);
        }
        confine::private_folder(&self.root)?;
        let new = self.root.join(NEW);
        confine::remove_tree(&new).map_err(io)?;
        confine::private_folder(&new)?;
        std::fs::write(new.join("of"), format!("{client}\n{repo}\n")).map_err(io)?;
        for n in 0..1000 {
            let base = self.root.join(name(n));
            if std::fs::symlink_metadata(&base).is_ok() {
                continue; // someone else's
            }
            std::fs::rename(&new, &base).map_err(io)?;
            return Ok(Folders::at(base));
        }
        Err(Error::Internal(
            "no name is left for a project folder".into(),
        ))
    }

    /// Delete one. Its `of` goes last: what could not be deleted stays in the
    /// list, and can be tried again.
    pub fn remove(&self, base: &Path) -> std::io::Result<()> {
        for name in crate::worker::sub_folders(base) {
            confine::remove_tree(&base.join(name))?;
        }
        confine::remove_tree(base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn places() -> (tempfile::TempDir, PathBuf, Places) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let data = home.join("Library/Application Support/Otto");
        std::fs::create_dir_all(&data).unwrap();
        let p = Places::new(&data, &home);
        (tmp, home, p)
    }

    #[test]
    fn the_folder_is_short_private_and_has_no_space() {
        let (_tmp, home, p) = places();
        // There already, and open to others.
        std::fs::create_dir_all(p.root()).unwrap();
        let open = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(p.root(), open).unwrap();
        let d = p.make("client", "repo").unwrap();
        let below = d.base.strip_prefix(home.join(".otto/rw")).unwrap();
        assert_eq!(below.to_str().unwrap().len(), NAME);
        assert!(!d.tmp.to_str().unwrap().contains(' '));
        for dir in [p.root(), &d.base] {
            let mode = std::fs::metadata(dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{}", dir.display());
        }
        // The longest socket a Go test makes with a name like these.
        let test = "TestServerAnswersOnSocket1234567890/001/server.sock";
        let long = format!(
            "/Users/maximilian-rutherford/.otto/rw/{}/t/{test}",
            below.display()
        );
        assert!(long.len() < 104, "{}", long.len());
        assert_eq!(
            p.make("client", "repo").unwrap().base,
            d.base,
            "the same one"
        );
        assert!(p.find("client", "other").is_none());

        // Another data folder: nothing in the person's home.
        let other = home.join("data");
        assert_eq!(Places::new(&other, &home).root(), other.join("rw"));
    }

    #[test]
    fn two_that_begin_alike_get_two_folders() {
        let (_tmp, _, p) = places();
        let name = |n: u32| format!("{n:08x}");
        let one = p.make_named("a", "r", name).unwrap();
        std::fs::write(one.base.join("mine"), "a").unwrap();
        let two = p.make_named("b", "r", name).unwrap();
        assert_ne!(one.base, two.base);
        assert_eq!(p.find("b", "r").unwrap().base, two.base);
        // Also when the first is gone: the second one is not made again.
        p.remove(&one.base).unwrap();
        assert_eq!(p.make_named("b", "r", name).unwrap().base, two.base);
        let three = p.make_named("a", "r", name).unwrap();
        assert!(!three.base.join("mine").exists());
        assert_eq!(p.all().len(), 2);
    }

    #[test]
    fn what_otto_did_not_make_is_not_used_and_a_link_is_refused() {
        let (_tmp, home, p) = places();
        std::fs::create_dir_all(p.root().join("00000000")).unwrap();
        let d = p.make_named("a", "r", |n| format!("{n:08x}")).unwrap();
        assert!(d.base.ends_with("00000001"));
        assert_eq!(p.all().len(), 1);
        p.remove(p.root()).unwrap();
        std::os::unix::fs::symlink(home.join("Library"), p.root()).unwrap();
        assert!(p.make("a", "r").is_err());
        assert!(std::fs::symlink_metadata(home.join("Library/new")).is_err());
    }
}
