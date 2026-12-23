//! Bind a push decision to immutable source and destination identities.
//! Only local reads happen before confirmation; the final command cannot follow
//! a later checkout, commit, upstream edit or background tracking-ref update.

use crate::fast_cache::PushTargetFull;
use crate::local::{push_err, AskPass, LocalGit, SpawnClass};
use crate::transport::TransportCredential;
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushTarget {
    pub branch: String,
    pub source_sha: String,
    pub remote: String,
    pub destination_ref: String,
    /// Hash instead of a URL: Git URLs can contain credentials.
    pub destination_hash: String,
    /// Also bind upstream changes that leave push.default=current unchanged.
    #[serde(default)]
    pub upstream_hash: String,
    pub remote_sha: Option<String>,
}

impl PushTarget {
    /// First publication has no exact upstream tip. Use only this destination's
    /// fetched history. Another fork can already have our unpublished work.
    /// Git adds /* to a literal --remotes pattern. Never accept a user glob.
    pub(crate) fn first_push_exclusion(&self) -> Option<String> {
        (self.remote_sha.is_none()
            && !self.remote.is_empty()
            && self.remote != "."
            && !self.remote.contains(['*', '?', '[', '\\']))
        .then(|| format!("--remotes={}", self.remote))
    }
}

fn changed() -> Error {
    Error::Conflict(
        "push target changed — refresh the repository and confirm the new source and destination"
            .into(),
    )
}

/// Parsed snapshot of `git config --list --null`. Git emits section and
/// variable names ASCII-lowercased while preserving subsection case.
struct GitConfigMap {
    entries: Vec<(String, String)>,
}

impl GitConfigMap {
    fn parse_null(raw: &str) -> Self {
        let mut entries = Vec::new();
        for rec in raw.split('\0') {
            if rec.is_empty() {
                continue;
            }
            let (k, v) = match rec.split_once('\n') {
                Some((k, v)) => (k, v),
                // Valueless boolean key (e.g. `[remote "origin"]\n\tmirror`) → "true".
                None => (rec, "true"),
            };
            entries.push((k.to_string(), v.to_string()));
        }
        Self { entries }
    }

    /// Last value for `key` (matches `git config --get`). Section and variable
    /// names in `key` must be ASCII lowercase.
    fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// All values for `key` in config order (matches `git config --get-all`).
    fn get_all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.entries
            .iter()
            .filter(move |(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Non-empty prefixes from `url.<base>.insteadOf` / `pushInsteadOf`.
    fn url_rewrite_prefixes(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().filter_map(|(k, v)| {
            let rest = k.strip_prefix("url.")?;
            if rest.ends_with(".insteadof") || rest.ends_with(".pushinsteadof") {
                (!v.is_empty()).then_some(v.as_str())
            } else {
                None
            }
        })
    }
}

/// The remote a plain `git push` of `branch` goes to (and its upstream
/// remote), or a 409 when the configuration makes that push publish more
/// than this one branch: `push.default=matching`, a `remote.<r>.push`
/// refspec or a mirror remote (G-014).
fn single_push_remote(cfg: &GitConfigMap, branch: &str) -> Result<(String, Option<String>)> {
    let upstream_remote = cfg
        .get(&format!("branch.{branch}.remote"))
        .map(|s| s.trim().to_string());
    let remote = cfg
        .get(&format!("branch.{branch}.pushremote"))
        .or_else(|| cfg.get("remote.pushdefault"))
        .map(|s| s.trim().to_string())
        .or_else(|| upstream_remote.clone())
        .unwrap_or_else(|| "origin".into());
    let mode = cfg.get("push.default").map(str::trim).unwrap_or("simple");
    if cfg.get(&format!("remote.{remote}.push")).is_some()
        || !matches!(mode, "simple" | "current" | "upstream")
        || cfg
            .get(&format!("remote.{remote}.mirror"))
            .is_some_and(|s| !s.trim().eq_ignore_ascii_case("false"))
    {
        return Err(Error::Conflict(format!(
            "this push would publish more than '{branch}' (push.default={mode}, a \
             remote.{remote}.push refspec or a mirror remote) — review the remote push \
             configuration or push from your Git client"
        )));
    }
    Ok((remote, upstream_remote))
}

impl LocalGit {
    /// A plain push of the checked-out branch sends only that branch, or
    /// fails with [`single_push_remote`]'s 409.
    pub(crate) async fn refuse_multi_ref_push(&self) -> Result<()> {
        let (cfg, branch) = tokio::join!(self.read_config(), self.current_branch());
        single_push_remote(&cfg?, &branch?).map(drop)
    }

    /// Publish only the revision covered by evidence. Branch movement while
    /// credentials are loaded cannot substitute an unverified commit. Explicit
    /// destination and flags suppress configured extra refs/tags/submodules;
    /// ordinary fast-forward rules apply (this never forces remote history).
    pub async fn push_revision(
        &self,
        token: Option<TransportCredential>,
        revision: &str,
        branch: &str,
    ) -> Result<()> {
        if !matches!(revision.len(), 40 | 64)
            || !revision.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(Error::Invalid(
                "publication requires a full commit ID".into(),
            ));
        }
        let destination = format!("refs/heads/{branch}");
        self.run_read(&["check-ref-format", &destination]).await?;
        let refspec = format!("{revision}:{destination}");
        let askpass = token.as_ref().map(AskPass::new).transpose()?;
        let envs = askpass.as_ref().map(AskPass::envs).unwrap_or_default();
        let (ok, out, err, code) = self
            .run_raw_class(
                &[
                    "push",
                    "--no-follow-tags",
                    "--no-mirror",
                    "--recurse-submodules=no",
                    "--",
                    "origin",
                    &refspec,
                ],
                &envs,
                SpawnClass::Remote,
            )
            .await?;
        if ok {
            Ok(())
        } else {
            Err(push_err(&err, &out, code))
        }
    }

    /// Where a push of `branch` goes, in git's own order (G-196):
    /// `branch.<b>.pushRemote`, `remote.pushDefault`, the branch's remote,
    /// then `origin`. Tag pushes use it with an empty branch.
    pub async fn push_remote_for(&self, branch: &str) -> String {
        let Ok(cfg) = self.read_config().await else {
            return "origin".into();
        };
        [
            format!("branch.{branch}.pushremote"),
            "remote.pushdefault".to_string(),
            format!("branch.{branch}.remote"),
        ]
        .iter()
        .filter_map(|k| cfg.get(k).map(str::trim))
        .find(|r| !r.is_empty() && *r != ".")
        .unwrap_or("origin")
        .to_string()
    }

    async fn read_config(&self) -> Result<GitConfigMap> {
        let (ok, out, err, _) = self
            .run_raw_class(&["config", "--list", "--null"], &[], SpawnClass::LocalRead)
            .await?;
        if !ok {
            return Err(Error::Upstream(format!(
                "cannot read push configuration: {err}"
            )));
        }
        Ok(GitConfigMap::parse_null(&out))
    }

    /// Read the checked-out branch's single-ref push destination.
    /// Served from an in-process `.git/config` + `HEAD` + ref stat-stamped
    /// cache (~0.1 ms warm, 0 subprocesses) while push execution still
    /// re-validates live via [`Self::push_target_with_url`].
    pub async fn push_target(&self) -> Result<PushTarget> {
        let stamp = match crate::fast_cache::get_push_target_cached(self.path(), &self.git_bin) {
            Ok((target, _, _, _)) => return Ok(target),
            Err(stamp) => stamp,
        };
        let (full, tracking_stamp) = self.push_target_stamped().await?;
        if let Some(stamp) = stamp {
            crate::fast_cache::put_push_target_cached(
                self.path(),
                &self.git_bin,
                stamp,
                tracking_stamp,
                &full,
            );
        }
        Ok(full.0)
    }

    /// The target, its single push URL and the local tracking ref the
    /// destination maps to (if any), and whether the branch has no upstream.
    async fn push_target_with_url(&self) -> Result<PushTargetFull> {
        Ok(self.push_target_stamped().await?.0)
    }

    /// [`Self::push_target_with_url`] and the tracking ref's cache stamp, taken
    /// before that ref is read.
    async fn push_target_stamped(&self) -> Result<(PushTargetFull, Option<u64>)> {
        let (cfg, branch) = tokio::join!(self.read_config(), self.current_branch());
        let cfg = cfg?;
        let branch = branch?;
        if branch == "HEAD" {
            return Err(Error::Conflict("check out a branch before pushing".into()));
        }
        let source_ref = format!("refs/heads/{branch}");
        let source_sha = self
            .run_read(&["rev-parse", "--verify", &source_ref])
            .await?
            .trim()
            .to_string();
        let (remote, upstream_remote) = single_push_remote(&cfg, &branch)?;
        let mode = cfg.get("push.default").map(str::trim).unwrap_or("simple");
        let merge = cfg
            .get(&format!("branch.{branch}.merge"))
            .map(|s| s.trim().to_string());
        let destination_ref = match mode {
            "upstream" if upstream_remote.as_deref() == Some(&remote) => {
                merge.clone().ok_or_else(changed)?
            }
            "upstream" => return Err(changed()),
            "simple"
                if upstream_remote.as_deref() == Some(&remote)
                    && merge.as_deref().is_some_and(|r| r != source_ref) =>
            {
                return Err(changed())
            }
            _ => source_ref.clone(),
        };
        if !destination_ref.starts_with("refs/heads/") {
            return Err(changed());
        }
        self.run_read(&["check-ref-format", &destination_ref])
            .await?;
        let urls = self
            .run_read(&["remote", "get-url", "--push", "--all", &remote])
            .await?;
        let urls: Vec<_> = urls.lines().filter(|s| !s.is_empty()).collect();
        let [first_url] = urls.as_slice() else {
            return Err(Error::Conflict("push requires exactly one push URL".into()));
        };
        let url = (*first_url).to_string();
        // Git has already applied the selected remote's rewrite. We pass the
        // resulting URL (never the alias) to push and bind its hash to review.
        // A further rewrite there would invalidate that binding.
        if cfg
            .url_rewrite_prefixes()
            .any(|prefix| url.starts_with(prefix))
        {
            return Err(Error::Conflict("Git would rewrite the reviewed push destination again. Check the remote URL rules.".into()));
        }
        // Never expand an alias containing no credentials to a credential in
        // the argument list. Ordinary SSH usernames are part of the address.
        if let Some((scheme, rest)) = url.split_once("://") {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            if let Some((user, _)) = authority.rsplit_once('@') {
                if !scheme.eq_ignore_ascii_case("ssh") || user.contains(':') {
                    return Err(Error::Conflict("Use a credential helper for this push URL and review the destination again.".into()));
                }
            }
        }
        let destination_hash = hex::encode(Sha256::digest(url.as_bytes()));
        // Reverse the fetch mapping to locate this destination's tracking ref.
        // Custom namespaces are supported; missing/negative mappings fail closed
        // when force is requested because no observed remote OID is available.
        let mut tracking = None;
        let fetch_key = format!("remote.{remote}.fetch");
        for mapping in cfg.get_all(&fetch_key) {
            let Some((src, dst)) = mapping.trim().trim_start_matches('+').split_once(':') else {
                continue;
            };
            if src == destination_ref {
                tracking = Some(dst.to_string());
                break;
            }
            if let (Some((sp, ss)), Some((dp, ds))) = (src.split_once('*'), dst.split_once('*')) {
                if let Some(middle) = destination_ref
                    .strip_prefix(sp)
                    .and_then(|v| v.strip_suffix(ss))
                {
                    tracking = Some(format!("{dp}{middle}{ds}"));
                    break;
                }
            }
        }
        let upstream_hash = hex::encode(Sha256::digest(format!(
            "{}\0{}\0{}",
            upstream_remote.as_deref().unwrap_or_default(),
            merge.as_deref().unwrap_or_default(),
            tracking.as_deref().unwrap_or_default()
        )));
        let tracking_stamp = tracking
            .as_deref()
            .and_then(|r| crate::fast_cache::loose_ref_stamp(self.path(), r));
        let remote_sha = match &tracking {
            Some(r) => {
                let (ok, out, _, _) = self
                    .run_raw_class(
                        &["rev-parse", "-q", "--verify", r],
                        &[],
                        SpawnClass::LocalRead,
                    )
                    .await?;
                ok.then(|| out.trim().to_string())
            }
            None => None,
        };
        let target = PushTarget {
            branch,
            source_sha,
            remote,
            destination_ref,
            destination_hash,
            upstream_hash,
            remote_sha,
        };
        Ok(((target, url, tracking, merge.is_none()), tracking_stamp))
    }

    /// A normal push keeps git's fast-forward and submodule checks. Name both
    /// endpoints explicitly so neither HEAD nor a remote edit can redirect it
    /// between local validation and the network process starting.
    pub(crate) async fn push_reviewed(
        &self,
        token: Option<TransportCredential>,
        expected: &PushTarget,
    ) -> Result<()> {
        let (fresh, url, tracking, publish) =
            self.push_target_with_url().await.map_err(|_| changed())?;
        if &fresh != expected {
            return Err(changed());
        }
        let refspec = format!("{}:{}", fresh.source_sha, fresh.destination_ref);
        let askpass = token.as_ref().map(AskPass::new).transpose()?;
        let envs = askpass.as_ref().map(AskPass::envs).unwrap_or_default();
        let (ok, out, err, code) = self
            .run_raw_class(
                &[
                    "push",
                    "--no-follow-tags",
                    "--no-mirror",
                    "--recurse-submodules=check",
                    "--",
                    &url,
                    &refspec,
                ],
                &envs,
                SpawnClass::Remote,
            )
            .await?;
        if !ok {
            return Err(push_err(&err, &out, code));
        }
        self.record_reviewed_push(fresh, tracking, publish).await;
        Ok(())
    }

    async fn record_reviewed_push(
        &self,
        fresh: PushTarget,
        tracking: Option<String>,
        publish: bool,
    ) {
        // Git may already have advanced the tracking ref for a URL matching
        // a single remote. Otherwise advance only the value we reviewed.
        if let Some(reference) = tracking.filter(|r| r.starts_with("refs/remotes/")) {
            let old = fresh.remote_sha.as_deref().unwrap_or_default();
            let _ = self
                .run_raw_class(
                    &[
                        "update-ref",
                        "--no-deref",
                        &reference,
                        &fresh.source_sha,
                        old,
                    ],
                    &[],
                    SpawnClass::LocalWrite,
                )
                .await;
            if publish {
                // SHA:ref cannot use push -u. Check the resulting tip and the
                // entire reviewed target regardless of who advanced the ref.
                let mut landed = fresh;
                landed.remote_sha = Some(landed.source_sha.clone());
                if self.push_target().await.is_ok_and(|now| now == landed) {
                    let _ = self
                        .run_raw_class(
                            &[
                                "branch",
                                &format!("--set-upstream-to={reference}"),
                                "--",
                                &landed.branch,
                            ],
                            &[],
                            SpawnClass::LocalWrite,
                        )
                        .await;
                }
            }
        }
    }

    /// Prepare exact argv without sending anything. An explicit lease binds the
    /// remote OID; SHA:ref and a resolved URL bind the source and destination even
    /// if an external CLI changes refs/config after this method returns. Also
    /// returns the tracking ref: pushing to a URL leaves it stale, so the
    /// caller moves it once the push lands.
    pub(crate) async fn force_push_args(
        &self,
        expected: &PushTarget,
    ) -> Result<(Vec<String>, String)> {
        let (fresh, url, tracking, _) = self.push_target_with_url().await.map_err(|_| changed())?;
        if &fresh != expected {
            return Err(changed());
        }
        let remote_sha = fresh.remote_sha.as_deref().ok_or_else(|| {
            Error::Conflict("fetch and review the destination branch before force pushing".into())
        })?;
        // Git ignores --force-if-includes with an explicit OID lease. Preserve
        // its integration protection ourselves: the observed remote commit must
        // be reachable from this branch's recent reflog (including pre-rewrite
        // tips), not merely fetched by a background worker. Bound argv and fail
        // closed if the relevant integration is older than the retained window.
        let reflog = self
            .run_read(&[
                "reflog",
                "show",
                "-n",
                "256",
                "--format=%H",
                &format!("refs/heads/{}", fresh.branch),
            ])
            .await?;
        let mut args = vec![
            "rev-list",
            "--max-count=1",
            remote_sha,
            "--not",
            &fresh.source_sha,
        ];
        args.extend(reflog.lines().filter(|s| !s.is_empty()));
        if !self.run_read(&args).await?.trim().is_empty() {
            return Err(Error::Conflict("force push refused: the fetched remote commits were never integrated into this branch — review and integrate them first".into()));
        }
        // A remote sha implies the tracking ref it was read from.
        let tracking = tracking.ok_or_else(changed)?;
        let args = vec![
            "push".into(),
            "--no-follow-tags".into(),
            "--no-mirror".into(),
            "--recurse-submodules=no".into(),
            format!(
                "--force-with-lease={}:{}",
                fresh.destination_ref, remote_sha
            ),
            "--".into(),
            url,
            format!("{}:{}", fresh.source_sha, fresh.destination_ref),
        ];
        Ok((args, tracking))
    }

    pub async fn push_confirmed(
        &self,
        token: Option<TransportCredential>,
        expected: &PushTarget,
    ) -> Result<()> {
        let (args, tracking) = self.force_push_args(expected).await?;
        let askpass = token.as_ref().map(AskPass::new).transpose()?;
        let envs = askpass.as_ref().map(AskPass::envs).unwrap_or_default();
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        let (ok, out, err, code) = self.run_raw_class(&args, &envs, SpawnClass::Remote).await?;
        if !ok {
            return Err(push_err(&err, &out, code));
        }
        // If Git left the tracking ref behind, advance it with the same lease.
        let old = expected.remote_sha.as_deref().unwrap_or_default();
        let _ = self
            .run_raw_class(
                &["update-ref", &tracking, &expected.source_sha, old],
                &[],
                SpawnClass::LocalWrite,
            )
            .await;
        Ok(())
    }
}

#[cfg(test)]
#[path = "push_tests.rs"]
mod tests;
