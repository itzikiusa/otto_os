//! Who may run a script that is a program, and which one. The person needs the
//! right to start a shell session in the workspace, and must have written or
//! approved exactly this text: it can come from an import, a git sync, an
//! agent, someone else's preset. Nobody approves for another person, and an
//! agent for nobody.

use otto_core::api::ScriptLang;
use otto_core::domain::{Capability, Feature, User};
use otto_core::{Error, Id, Result};
use otto_state::{GrantsRepo, UsersRepo};
use sha2::{Digest, Sha256};

use super::tools::name;
use crate::engine::ApiClientCtx;

const NOT_ALLOWED: &str =
    "Scripts in this language are programs on this computer. To run them you \
    need the right to start a shell session in this workspace.";

/// `user` may start a shell session in `wid`.
pub async fn may_run(ctx: &dyn ApiClientCtx, wid: &Id, user: &User) -> Result<()> {
    ctx.require_editor(user, wid).await?;
    let grants = GrantsRepo::new(ctx.repo().pool().clone());
    match grants.capability_of(user, Feature::Agents).await? {
        Capability::Edit | Capability::Admin => Ok(()),
        _ => Err(Error::Forbidden(NOT_ALLOWED.into())),
    }
}

/// The text as it is approved: another language is another program.
fn code_hash(lang: ScriptLang, code: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(lang.as_str());
    hash.update([0]);
    hash.update(code);
    hex::encode(hash.finalize())
}

pub async fn approved(
    ctx: &dyn ApiClientCtx,
    user: &Id,
    lang: ScriptLang,
    code: &str,
) -> Result<bool> {
    let hash = code_hash(lang, code);
    ctx.repo().script_approved(user, &hash).await
}

/// Remember that `user`, a person, wrote or read `code` and lets it run.
pub async fn approve(
    ctx: &dyn ApiClientCtx,
    user: &Id,
    lang: ScriptLang,
    code: &str,
) -> Result<()> {
    let hash = code_hash(lang, code);
    ctx.repo().approve_script(user, &hash, lang.as_str()).await
}

/// Whether `code` runs for `actor` without anyone being asked: a send, an
/// automation, an agent's call.
pub(super) async fn check(
    ctx: &dyn ApiClientCtx,
    wid: &Id,
    actor: &Id,
    lang: ScriptLang,
    code: &str,
) -> Result<()> {
    let users = UsersRepo::new(ctx.repo().pool().clone());
    let user = users
        .get(actor)
        .await
        .map_err(|_| Error::Forbidden(NOT_ALLOWED.into()))?;
    if user.disabled {
        return Err(Error::Forbidden(NOT_ALLOWED.into()));
    }
    may_run(ctx, wid, &user).await?;
    if approved(ctx, actor, lang, code).await? {
        return Ok(());
    }
    let person = match user.display_name.trim() {
        "" => &user.username,
        name => name,
    };
    Err(Error::Conflict(format!(
        "this script in {} is new or has changed, and {} has not approved it yet. Open the \
         request on the API page, read the script and send it once.",
        name(lang),
        person
    )))
}

/// The reason alone, for a script's log: without the kind of error before it.
pub(super) fn reason(error: Error) -> String {
    match error {
        Error::Forbidden(text) | Error::Conflict(text) => text,
        other => other.public_message(),
    }
}
