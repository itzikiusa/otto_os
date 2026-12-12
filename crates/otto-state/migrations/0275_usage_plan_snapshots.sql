-- Only the latest normalized allowance per login. Never a CLI response,
-- session credential, prompt, account name or error message.
CREATE TABLE usage_plan_snapshots (
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    login TEXT NOT NULL,
    account_id TEXT REFERENCES provider_accounts(id) ON DELETE CASCADE,
    home TEXT NOT NULL,
    taken_at TEXT NOT NULL,
    snapshot TEXT NOT NULL,
    PRIMARY KEY (user_id, login)
);
