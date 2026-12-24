//! Which subscription account a session runs under (`meta.account_id`).

use std::path::{Path, PathBuf};

use otto_core::provider_accounts::ProviderAccount;

use super::*;

impl SessionManager {
    pub(super) async fn resolve_account(
        &self,
        owner: &Id,
        provider: &str,
        meta: &serde_json::Value,
    ) -> Result<Option<(ProviderAccount, PathBuf)>> {
        let Some(value) = meta.get("account_id").filter(|v| !v.is_null()) else {
            return Ok(None);
        };
        let id = value.as_str().filter(|s| !s.is_empty()).ok_or_else(|| {
            Error::Invalid("account_id must be a nonempty profile ID or null".into())
        })?;
        let (account, root) = self.own_account(owner, provider, id).await?;
        let home = crate::accounts::account_home(root, &account.id)?;
        crate::accounts::prepare_home(&home)?;
        Ok(Some((account, home)))
    }

    /// Whether `owner` may run `provider` under account `id`.
    pub async fn check_account(&self, owner: &Id, provider: &str, id: &str) -> Result<()> {
        match self.own_account(owner, provider, id).await {
            Err(Error::NotFound(_)) => Err(Error::Invalid(format!(
                "the {provider} account picked here is not one of yours; pick another"
            ))),
            found => found.map(|_| ()),
        }
    }

    async fn own_account(
        &self,
        owner: &Id,
        provider: &str,
        id: &str,
    ) -> Result<(ProviderAccount, &Path)> {
        let (repo, root) = self
            .provider_accounts
            .as_ref()
            .ok_or_else(|| Error::Invalid("provider account support is unavailable".into()))?;
        let account = repo.get(owner, &id.to_owned()).await?;
        if account.provider != provider {
            return Err(Error::Invalid(
                "selected account belongs to a different provider".into(),
            ));
        }
        Ok((account, root))
    }
}
