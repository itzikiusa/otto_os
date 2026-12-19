//! Recoverable composer content, scoped to a person and runtime session.
use crate::agent_runtime::{PromptFile, RuntimeAccessMode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ComposerContextKind {
    ReviewComment,
    Diff,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComposerContext {
    pub id: String,
    pub kind: ComposerContextKind,
    pub label: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeDraftContent {
    pub text: String,
    pub images: Vec<PromptFile>,
    pub model: Option<String>,
    /// True when the user explicitly chose "Default model" (`model: null` in UI)
    /// rather than leaving the model untouched (`model: undefined` / inherit).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub model_default: bool,
    pub effort: Option<String>,
    pub access_mode: Option<RuntimeAccessMode>,
    /// Keep a planning request in Plan mode even after the slash command
    /// has been stripped from the editable text. Older drafts default off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plan: bool,
    pub fresh_context: bool,
    /// An armed provider switch: the next send continues on this provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// An armed account switch: `Some("")` = default login, `Some(id)` = named
    /// subscription account, `None` = keep current (or default on provider switch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub context: Vec<ComposerContext>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeDraftRecord {
    pub revision: i64,
    pub draft: Option<RuntimeDraftContent>,
}
#[derive(Debug, Deserialize)]
pub struct SaveRuntimeDraftReq {
    pub revision: i64,
    pub draft: RuntimeDraftContent,
}
