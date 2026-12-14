-- A NULL issue key is an uncertain submission, even after the retry delay.
-- Keep only the destination identity and receipt, never a ticket draft.
CREATE TABLE issue_follow_ups (
    account_id TEXT NOT NULL REFERENCES issue_accounts(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    server_hash TEXT NOT NULL,
    follow_up_id TEXT NOT NULL CHECK (length(follow_up_id) = 64 AND follow_up_id NOT GLOB '*[^0-9a-f]*'),
    project_key TEXT NOT NULL CHECK (length(project_key) > 0),
    attempt_id TEXT NOT NULL,
    started_ms INTEGER NOT NULL,
    issue_key TEXT CHECK (length(issue_key) > 0),
    PRIMARY KEY (account_id, user_id, server_hash, follow_up_id)
);
CREATE INDEX issue_follow_ups_actor ON issue_follow_ups(user_id);
