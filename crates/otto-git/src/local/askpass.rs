//! Askpass helper for https remotes. Split out of `local.rs` (LOC ratchet).

use std::path::PathBuf;

use otto_core::{Error, Result};

use crate::transport::TransportCredential;

/// Temp executable script handed to git via GIT_ASKPASS. Echoes a placeholder
/// username or token only for an HTTP(S) prompt matching the credential's
/// approved authority. The token lives in OTTO_GIT_TOKEN, never on disk.
/// Generic/SSH prompts and rewritten unrelated destinations are refused. Works for
/// GitHub (any username + PAT), Bitbucket (see [`AskPass::envs`] — API tokens
/// need the magic `x-bitbucket-api-token-auth` username; access tokens use
/// `x-token-auth`) and GitLab (any username + PAT).
pub(crate) struct AskPass {
    // Held to keep the temp file alive for the duration of the command.
    _file: tempfile::TempPath,
    path: PathBuf,
    credential: TransportCredential,
}

impl AskPass {
    pub(crate) fn new(credential: &TransportCredential) -> Result<Self> {
        use std::io::Write;
        let mut f = tempfile::Builder::new()
            .prefix("otto-askpass-")
            .suffix(".sh")
            .tempfile()
            .map_err(|e| Error::Internal(format!("askpass tmp: {e}")))?;
        f.write_all(include_bytes!("../askpass.sh"))
            .map_err(|e| Error::Internal(format!("askpass write: {e}")))?;
        f.flush().ok();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(f.path(), std::fs::Permissions::from_mode(0o700))
                .map_err(|e| Error::Internal(format!("askpass chmod: {e}")))?;
        }
        let path = f.path().to_path_buf();
        Ok(Self {
            _file: f.into_temp_path(),
            path,
            credential: credential.clone(),
        })
    }

    pub(crate) fn envs(&self) -> Vec<(String, String)> {
        let mut envs = vec![
            (
                "GIT_ASKPASS".to_string(),
                self.path.to_string_lossy().into_owned(),
            ),
            ("OTTO_GIT_TOKEN".to_string(), self.credential.token.clone()),
            (
                "OTTO_GIT_ORIGINS".to_string(),
                self.credential.origins.join("\n"),
            ),
            ("OTTO_GIT_USERNAME".to_string(), "x-token-auth".to_string()),
            // System credential helpers (osxkeychain) run BEFORE askpass, and
            // a stale credential they serve (e.g. a dying Bitbucket app
            // password) draws a 410 — a HARD error git never retries with the
            // next credential source, so the account token below is never
            // consulted. When Otto supplies the credential it must be
            // authoritative: reset the helper list via config-env (the
            // equivalent of `git -c credential.helper=`).
            ("GIT_CONFIG_COUNT".to_string(), "1".to_string()),
            (
                "GIT_CONFIG_KEY_0".to_string(),
                "credential.helper".to_string(),
            ),
            ("GIT_CONFIG_VALUE_0".to_string(), String::new()),
        ];
        // Atlassian API tokens (the app-password replacement, prefix ATATT)
        // authenticate git-over-HTTPS only under this exact magic username —
        // `x-token-auth` (the default) gets 410 Gone from bitbucket.org. The
        // prefix is Atlassian-specific, so this never misfires for GitHub
        // (ghp_/github_pat_) or GitLab (glpat-) tokens.
        if self.credential.token.starts_with("ATATT") {
            envs.push((
                "OTTO_GIT_USERNAME".to_string(),
                "x-bitbucket-api-token-auth".to_string(),
            ));
        }
        envs
    }
}
