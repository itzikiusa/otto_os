//! Provider-owned subscription logins. These records never contain credentials.
use crate::Id;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderAccount {
    pub id: Id,
    pub provider: String,
    pub label: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateProviderAccount {
    pub provider: String,
    pub label: String,
}

/// Credentials a CLI would use instead of a profile's own subscription login;
/// every launch on a profile drops them.
pub const ALTERNATE_AUTH_ENV: [&str; 6] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "CODEX_ACCESS_TOKEN",
];

/// The `-c` overrides every `codex` run on a Codex profile takes (before its
/// subcommand): the login lives in the Keychain entry of the profile's
/// `CODEX_HOME`, not in an `auth.json` there, so a run without them is
/// signed out.
pub const CODEX_ACCOUNT_CONFIG: [&str; 4] = [
    "-c",
    "forced_login_method=\"chatgpt\"",
    "-c",
    "cli_auth_credentials_store=\"keyring\"",
];

#[derive(Debug, Deserialize)]
pub struct LoginProviderAccount {
    pub workspace_id: Id,
}
