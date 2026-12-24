//! Pure batched filesystem path verification for `POST /api/v1/fs/resolve`.
//!
//! Kept in `otto-core` so `otto-server`'s route handler stays a thin wrapper
//! and every crate can reuse the exact same resolution rules: cwd, extra roots,
//! enclosing `.git` root fallback, git-diff `a/`/`b/` prefix stripping,
//! trailing-`/` directory hint, and non-root secret-path confinement.
//!
//! Agents rarely print a path from the folder their session started in: they
//! name a file by its last part (`App.svelte:109`), from inside another
//! worktree, with the repository's own name in front, or with a leading slash
//! that means the repository. With `search` those are looked up too, in the
//! order a person would: where the agent works ([`ResolveContext::work_dirs`]),
//! the session's folders, sibling repositories, the file list of the
//! repository, and its other worktrees.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::paths::{expand_home_strict, is_broad_non_project_root};
use crate::secret_paths::{in_protected_dir, is_denied_file};

/// Maximum candidates accepted per `POST /api/v1/fs/resolve` request.
pub const MAX_RESOLVE_CANDIDATES: usize = 128;
/// At most this many files are offered for one ambiguous name.
pub const MAX_RESOLVE_MATCHES: usize = 20;
/// Repositories whose file list one request may read.
const MAX_SEARCH_REPOS: usize = 12;
/// Worktrees of the session's repository one request may look in.
const MAX_WORKTREES: usize = 40;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct FsResolveRequest {
    pub candidates: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub roots: Vec<String>,
    /// Also look up what no folder holds under the printed path.
    #[serde(default)]
    pub search: bool,
    /// The session that printed the paths; with `search`, the folders its
    /// agent works in are tried as well.
    #[serde(default)]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FsResolveResult {
    pub candidate: String,
    pub exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub is_dir: bool,
    /// Every file the name fits, best first (`path` is the first), when it
    /// fits more than one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FsResolveResponse {
    pub results: Vec<FsResolveResult>,
}

/// The files of a git repository, relative to its root.
pub type RepoFiles<'a> = &'a dyn Fn(&Path) -> Option<Arc<Vec<String>>>;

/// What the daemon knows beyond the request, for `search`.
#[derive(Default)]
pub struct ResolveContext<'a> {
    /// Repositories the session's agent works in, most used first.
    pub work_dirs: Vec<PathBuf>,
    /// The end of the session's transcript: of several files with one name,
    /// those the agent wrote out in full there are meant.
    pub recent: Option<Arc<str>>,
    pub repo_files: Option<RepoFiles<'a>>,
}

struct Hit {
    path: String,
    is_dir: bool,
    matches: Vec<String>,
}

fn git_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|a| !is_broad_non_project_root(a) && a.join(".git").exists())
        .map(Path::to_path_buf)
}

/// The `.git` folder a checkout shares with its other worktrees.
#[allow(clippy::disallowed_methods)] // sync helper of resolve_candidates_with
fn git_common_dir(root: &Path) -> Option<PathBuf> {
    let dot = root.join(".git");
    if dot.is_dir() {
        return dot.canonicalize().ok();
    }
    let raw = std::fs::read_to_string(&dot).ok()?;
    let dir = raw.lines().find_map(|l| l.trim().strip_prefix("gitdir:"))?;
    // <common>/worktrees/<name>
    let dir = root.join(dir.trim()).canonicalize().ok()?;
    let worktrees = dir.parent()?;
    (worktrees.file_name()? == "worktrees").then(|| worktrees.parent().map(Path::to_path_buf))?
}

/// The other checkouts of a repository, last used first.
#[allow(clippy::disallowed_methods)] // sync helper of resolve_candidates_with
fn worktrees(common: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(common.join("worktrees"))
        .into_iter()
        .flatten()
        .flatten()
        .take(4 * MAX_WORKTREES)
    {
        let admin = entry.path();
        let Ok(gitdir) = std::fs::read_to_string(admin.join("gitdir")) else {
            continue;
        };
        let Some(root) = Path::new(gitdir.trim()).parent() else {
            continue;
        };
        let used = std::fs::metadata(admin.join("index"))
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        found.push((used, root.to_path_buf()));
    }
    found.sort_by_key(|(used, _)| std::cmp::Reverse(*used));
    found.truncate(MAX_WORKTREES);
    let main = common
        .file_name()
        .is_some_and(|n| n == ".git")
        .then(|| common.parent().map(Path::to_path_buf))
        .flatten();
    found.into_iter().map(|(_, p)| p).chain(main).collect()
}

/// How a printed path is compared with a repository's file list: its end
/// (`shell/App.svelte`), or its start and end around a cut-out middle
/// (`ui/…/App.svelte`).
struct Pattern<'a> {
    head: &'a str,
    tail: &'a str,
}

impl<'a> Pattern<'a> {
    fn new(rel: &'a str) -> Option<Self> {
        let cut = rel
            .find('…')
            .map(|i| (i, '…'.len_utf8()))
            .or_else(|| rel.starts_with(".../").then_some((0, 3)))
            .or_else(|| rel.find("/.../").map(|i| (i + 1, 3)));
        let (head, tail) = match cut {
            Some((at, len)) => (&rel[..at], rel[at + len..].trim_start_matches('/')),
            None => ("", rel),
        };
        (!tail.is_empty() && !tail.contains('…')).then_some(Self { head, tail })
    }

    /// The repository-relative file or folder this names in `file`.
    fn matches<'f>(&self, file: &'f str, dirs: bool) -> Option<&'f str> {
        if !file.starts_with(self.head) {
            return None;
        }
        let on_edge = |at: usize| at == 0 || file.as_bytes()[at - 1] == b'/';
        if dirs {
            return file.match_indices(self.tail).find_map(|(at, _)| {
                let end = at + self.tail.len();
                (on_edge(at) && file.as_bytes().get(end) == Some(&b'/')).then(|| &file[..end])
            });
        }
        (file.ends_with(self.tail) && on_edge(file.len() - self.tail.len())).then_some(file)
    }
}

/// Where `rel` was last written out in full in the transcript, if it was.
fn last_mention(recent: &str, repo: &str, rel: &str) -> Option<usize> {
    if !rel.contains('/') {
        return recent.rfind(&format!("{repo}/{rel}"));
    }
    recent.rmatch_indices(rel).take(32).find_map(|(at, _)| {
        let before = &recent[..at];
        let whole = match before.chars().next_back() {
            None => true,
            Some('/') => before[..at - 1].ends_with(repo) || before.ends_with("./"),
            Some(c) => !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '@' | '+')),
        };
        whole.then_some(at)
    })
}

/// [`resolve_candidates_with`] without anything beyond the request.
pub fn resolve_candidates_blocking(req: FsResolveRequest, restricted: bool) -> FsResolveResponse {
    resolve_candidates_with(req, restricted, &ResolveContext::default())
}

struct Resolver<'a> {
    restricted: bool,
    /// Folders a relative path is joined to, in order.
    roots: Vec<PathBuf>,
    /// Repositories searched by name, in order.
    repos: Vec<PathBuf>,
    /// The other checkouts of the session's repository.
    worktrees: std::cell::OnceCell<Vec<PathBuf>>,
    common: Option<PathBuf>,
    search: bool,
    ctx: &'a ResolveContext<'a>,
}

fn push_new(list: &mut Vec<PathBuf>, path: PathBuf) {
    if !list.contains(&path) {
        list.push(path);
    }
}

impl<'a> Resolver<'a> {
    fn new(req: &FsResolveRequest, restricted: bool, ctx: &'a ResolveContext<'a>) -> Self {
        let cwd = req
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| expand_home_strict(s).ok());
        // Enclosing `.git` root walked up from `cwd` (once per batch) so
        // repo-root-relative paths still resolve from a nested folder.
        let cwd_repo = cwd.as_deref().and_then(git_root);
        let common = cwd_repo.as_deref().and_then(git_common_dir);
        let work_dirs: &[PathBuf] = if req.search { &ctx.work_dirs } else { &[] };

        let mut roots: Vec<PathBuf> = Vec::new();
        // The agent works in another worktree of the session's repository: a
        // path it prints means that copy, not the one in the start folder.
        if let (Some(cwd), Some(repo), Some(common)) = (&cwd, &cwd_repo, &common) {
            let lead = work_dirs
                .iter()
                .find(|d| git_common_dir(d).as_ref() == Some(common))
                .filter(|d| d.canonicalize().ok() != repo.canonicalize().ok());
            if let Some(lead) = lead {
                if let Ok(inside) = cwd.strip_prefix(repo) {
                    push_new(&mut roots, lead.join(inside));
                }
                push_new(&mut roots, lead.clone());
            }
        }
        if let Some(c) = cwd {
            push_new(&mut roots, c);
        }
        for r in &req.roots {
            if let Ok(p) = expand_home_strict(r.trim()) {
                if p.is_absolute() {
                    push_new(&mut roots, p);
                }
            }
        }
        if let Some(repo) = cwd_repo {
            push_new(&mut roots, repo);
        }
        for d in work_dirs {
            push_new(&mut roots, d.clone());
        }
        let mut repos = Vec::new();
        if req.search {
            for repo in roots.iter().filter_map(|r| git_root(r)) {
                push_new(&mut repos, repo);
            }
            repos.truncate(MAX_SEARCH_REPOS);
        }
        Self {
            restricted,
            roots,
            repos,
            worktrees: std::cell::OnceCell::new(),
            common,
            search: req.search,
            ctx,
        }
    }

    #[allow(clippy::disallowed_methods)] // sync helper of resolve_candidates_with
    fn probe(&self, p: &Path, dir_only: bool) -> Option<Hit> {
        let canon = p.canonicalize().ok()?;
        if self.restricted && (in_protected_dir(&canon) || is_denied_file(&canon)) {
            return None;
        }
        let is_dir = std::fs::metadata(&canon).ok()?.is_dir();
        (!dir_only || is_dir).then(|| Hit {
            path: canon.to_string_lossy().into_owned(),
            is_dir,
            matches: Vec::new(),
        })
    }

    fn resolve(&self, candidate: &str) -> Option<Hit> {
        let trimmed = candidate.trim();
        if trimmed.is_empty() || trimmed.len() > 4096 || trimmed.contains(['\0', '\n', '\r']) {
            return None;
        }
        let dir_only = trimmed.len() > 1 && trimmed.ends_with('/');
        let clean = match trimmed.trim_end_matches('/') {
            _ if !dir_only => trimmed,
            "" => "/",
            stripped => stripped,
        };
        if clean.starts_with('/') || clean == "~" || clean.starts_with("~/") {
            let hit = expand_home_strict(clean)
                .ok()
                .and_then(|p| self.probe(&p, dir_only));
            // `/apps/api/main.go` can mean the repository, not the disk. One
            // part alone (`/review`) is a command.
            let inside = clean.trim_start_matches('/');
            if hit.is_some() || !self.search || !clean.starts_with('/') || !inside.contains('/') {
                return hit;
            }
            // A web address (`/games/all-games`) is not the end of a folder's path.
            return self
                .under_roots(inside, dir_only)
                .or_else(|| (!dir_only).then(|| self.by_name(inside, &[false]))?);
        }
        let mut rel = clean;
        while let Some(stripped) = rel.strip_prefix("./") {
            rel = stripped;
        }
        let diff = rel.strip_prefix("a/").or_else(|| rel.strip_prefix("b/"));
        let hit = std::iter::once(rel)
            .chain(diff)
            .find_map(|variant| self.under_roots(variant, dir_only));
        if hit.is_some() || !self.search || rel.is_empty() {
            return hit;
        }
        self.beside_repos(rel, dir_only)
            .or_else(|| self.by_name(rel, if dir_only { &[true] } else { &[false, true] }))
            .or_else(|| self.in_worktrees(rel, dir_only))
    }

    fn under_roots(&self, rel: &str, dir_only: bool) -> Option<Hit> {
        self.roots
            .iter()
            .find_map(|root| self.probe(&root.join(rel), dir_only))
    }

    /// `other-repo/src/x.go`: the first part is a repository next to ours.
    fn beside_repos(&self, rel: &str, dir_only: bool) -> Option<Hit> {
        if !rel.contains('/') || rel.starts_with("..") {
            return None;
        }
        self.repos
            .iter()
            .filter_map(|repo| repo.parent())
            .find_map(|parent| self.probe(&parent.join(rel), dir_only))
    }

    fn in_worktrees(&self, rel: &str, dir_only: bool) -> Option<Hit> {
        let common = self.common.as_deref()?;
        self.worktrees
            .get_or_init(|| worktrees(common))
            .iter()
            .find_map(|root| self.probe(&root.join(rel), dir_only))
    }

    /// Files whose path ends in what was printed, from the first repository
    /// that has any. `kinds`: files (`false`), folders (`true`), in order.
    fn by_name(&self, rel: &str, kinds: &[bool]) -> Option<Hit> {
        let list = self.ctx.repo_files?;
        if rel.starts_with("..") && !rel.starts_with("...") {
            return None;
        }
        let pattern = Pattern::new(rel)?;
        for repo in &self.repos {
            let Some(files) = list(repo) else { continue };
            let mut found: Vec<&str> = Vec::new();
            for &dirs in kinds {
                found.extend(files.iter().filter_map(|f| pattern.matches(f, dirs)));
                if !found.is_empty() {
                    break;
                }
            }
            found.sort_unstable();
            found.dedup();
            let name = repo.to_string_lossy();
            if let (Some(recent), true) = (self.ctx.recent.as_deref(), found.len() > 1) {
                let mut mentioned: Vec<(usize, &str)> = found
                    .iter()
                    .take(400)
                    .filter_map(|f| last_mention(recent, &name, f).map(|at| (at, *f)))
                    .collect();
                if !mentioned.is_empty() {
                    mentioned.sort_unstable_by_key(|(at, _)| std::cmp::Reverse(*at));
                    found = mentioned.into_iter().map(|(_, f)| f).collect();
                } else {
                    found.sort_by_key(|f| (f.matches('/').count(), f.len()));
                }
            } else {
                found.sort_by_key(|f| (f.matches('/').count(), f.len()));
            }
            let mut hits = found
                .into_iter()
                .filter_map(|f| self.probe(&repo.join(f), kinds == [true]))
                .take(MAX_RESOLVE_MATCHES);
            let Some(mut best) = hits.next() else {
                continue;
            };
            let others: Vec<String> = hits.map(|h| h.path).collect();
            if !others.is_empty() {
                best.matches = std::iter::once(best.path.clone()).chain(others).collect();
            }
            return Some(best);
        }
        None
    }
}

/// Resolve a batch of printed path candidates. Blocking: callers run it on the
/// blocking pool.
pub fn resolve_candidates_with(
    req: FsResolveRequest,
    restricted: bool,
    ctx: &ResolveContext<'_>,
) -> FsResolveResponse {
    let resolver = Resolver::new(&req, restricted, ctx);
    let results = req
        .candidates
        .into_iter()
        .map(|candidate| match resolver.resolve(&candidate) {
            Some(hit) => FsResolveResult {
                candidate,
                exists: true,
                path: Some(hit.path),
                is_dir: hit.is_dir,
                matches: hit.matches,
            },
            None => FsResolveResult {
                candidate,
                exists: false,
                path: None,
                is_dir: false,
                matches: Vec::new(),
            },
        })
        .collect();
    FsResolveResponse { results }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_leading_slashes_resolve_root_not_cwd() {
        let cwd = std::env::temp_dir();
        let req = FsResolveRequest {
            candidates: vec!["//".into(), "///".into()],
            cwd: Some(cwd.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let resp = resolve_candidates_blocking(req, false);
        assert_eq!(resp.results.len(), 2);
        for res in &resp.results {
            assert!(res.exists);
            assert!(res.is_dir);
            assert_eq!(
                res.path.as_deref(),
                Some("/"),
                "candidate {:?} must resolve to root, not cwd",
                res.candidate
            );
        }
    }

    struct Tree(tempfile::TempDir);

    impl Tree {
        fn new(files: &[&str]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            for f in files {
                let p = dir.path().join(f);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, "x").unwrap();
            }
            Self(dir)
        }
        fn at(&self, rel: &str) -> PathBuf {
            self.0.path().canonicalize().unwrap().join(rel)
        }
        fn str(&self, rel: &str) -> String {
            self.at(rel).to_string_lossy().into_owned()
        }
    }

    /// Every file below `root` that is not in `.git` or another checkout.
    fn list(root: &Path) -> Option<Arc<Vec<String>>> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if e.file_name() == ".git" {
                    continue;
                }
                if p.is_dir() {
                    walk(root, &p, out);
                } else {
                    out.push(p.strip_prefix(root).unwrap().to_string_lossy().into_owned());
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        Some(Arc::new(out))
    }

    fn ask(
        cwd: &Path,
        candidates: &[&str],
        work_dirs: Vec<PathBuf>,
        recent: Option<&str>,
    ) -> Vec<FsResolveResult> {
        let req = FsResolveRequest {
            candidates: candidates.iter().map(|c| c.to_string()).collect(),
            cwd: Some(cwd.to_string_lossy().into_owned()),
            search: true,
            ..Default::default()
        };
        let ctx = ResolveContext {
            work_dirs,
            recent: recent.map(Arc::from),
            repo_files: Some(&list),
        };
        resolve_candidates_with(req, false, &ctx).results
    }

    #[test]
    fn a_file_is_found_by_the_end_of_its_path() {
        let t = Tree::new(&[
            "app/.git/HEAD",
            "app/ui/src/shell/App.svelte",
            "app/ui/src/shell/MyApp.svelte",
            "app/crates/core/src/lib.rs",
            "app/crates/core/tests/latency/one.rs",
        ]);
        let r = ask(
            &t.at("app"),
            &[
                "App.svelte",
                "shell/App.svelte",
                "ui/…/App.svelte",
                "…/core/src/lib.rs",
                "crates/.../lib.rs",
                "core/tests/latency/",
                "tests/latency",
                "/ui/src/shell/App.svelte",
                "/shell/App.svelte",
                "pp.svelte",
                "/shell",
                "docs/…/App.svelte",
            ],
            vec![],
            None,
        );
        let got: Vec<_> = r.iter().map(|r| r.path.clone()).collect();
        let app = Some(t.str("app/ui/src/shell/App.svelte"));
        let lib = Some(t.str("app/crates/core/src/lib.rs"));
        let latency = Some(t.str("app/crates/core/tests/latency"));
        assert_eq!(
            got,
            [
                app.clone(),
                app.clone(),
                app.clone(),
                lib.clone(),
                lib,
                latency.clone(),
                latency,
                app.clone(),
                app,
                None,
                None,
                None
            ]
        );
        assert!(r[5].is_dir && r[6].is_dir);
        assert!(r.iter().all(|r| r.matches.is_empty()));
    }

    #[test]
    fn without_search_only_the_folders_count() {
        let t = Tree::new(&["app/.git/HEAD", "app/ui/App.svelte"]);
        let req = FsResolveRequest {
            candidates: vec!["App.svelte".into(), "/ui/App.svelte".into()],
            cwd: Some(t.str("app")),
            ..Default::default()
        };
        let ctx = ResolveContext {
            repo_files: Some(&list),
            ..Default::default()
        };
        let r = resolve_candidates_with(req, false, &ctx).results;
        assert!(r.iter().all(|r| !r.exists));
    }

    #[test]
    fn several_files_are_all_offered_unless_the_agent_named_one() {
        let t = Tree::new(&["r/.git/HEAD", "r/a/deep/mod.rs", "r/b/mod.rs", "r/c/mod.rs"]);
        let r = ask(&t.at("r"), &["mod.rs"], vec![], None);
        assert_eq!(
            r[0].matches,
            [
                t.str("r/b/mod.rs"),
                t.str("r/c/mod.rs"),
                t.str("r/a/deep/mod.rs")
            ]
        );
        assert_eq!(r[0].path, Some(t.str("r/b/mod.rs")));
        // `xc/mod.rs` is another file; `c/mod.rs` in full is this one.
        let said = format!("see xb/mod.rs, then edit {}", t.str("r/c/mod.rs"));
        let r = ask(&t.at("r"), &["mod.rs"], vec![], Some(&said));
        assert_eq!(r[0].path, Some(t.str("r/c/mod.rs")));
        assert!(r[0].matches.is_empty());
    }

    #[test]
    fn a_neighbour_repository_is_found_by_its_name() {
        let t = Tree::new(&["api/.git/HEAD", "api/main.go", "reports/services/x.go"]);
        let r = ask(
            &t.at("api"),
            &["reports/services/x.go", "api/main.go"],
            vec![],
            None,
        );
        assert_eq!(r[0].path, Some(t.str("reports/services/x.go")));
        assert_eq!(r[1].path, Some(t.str("api/main.go")));
    }

    #[test]
    fn the_worktree_the_agent_works_in_comes_before_the_start_folder() {
        let t = Tree::new(&[
            "app/.git/HEAD",
            "app/.git/worktrees/feat/index",
            "app/src/view.ts",
            "feat/src/view.ts",
            "feat/src/new.ts",
        ]);
        std::fs::write(t.at("app/.git/worktrees/feat/gitdir"), t.str("feat/.git\n")).unwrap();
        std::fs::write(
            t.at("feat").join(".git"),
            format!("gitdir: {}\n", t.str("app/.git/worktrees/feat")),
        )
        .unwrap();
        // Working there: that copy.
        let r = ask(&t.at("app"), &["src/view.ts"], vec![t.at("feat")], None);
        assert_eq!(r[0].path, Some(t.str("feat/src/view.ts")));
        // Working in the start folder, or unknown: its own copy, and a file
        // that only the worktree has is still found.
        for dirs in [vec![t.at("app"), t.at("feat")], vec![]] {
            let r = ask(&t.at("app"), &["src/view.ts", "src/new.ts"], dirs, None);
            assert_eq!(r[0].path, Some(t.str("app/src/view.ts")));
            assert_eq!(r[1].path, Some(t.str("feat/src/new.ts")));
        }
    }
}
