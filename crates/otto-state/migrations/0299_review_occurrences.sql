-- A finding is a mutable triage item. Its observation belongs to one
-- review, and is replaced together with that draft on a summarizer retry.
CREATE TABLE review_occurrences (
    review_id TEXT NOT NULL REFERENCES pr_reviews(id) ON DELETE CASCADE,
    finding_id TEXT NOT NULL REFERENCES review_findings(id) ON DELETE CASCADE,
    comment_id TEXT REFERENCES pr_review_comments(id) ON DELETE SET NULL,
    active INTEGER NOT NULL DEFAULT 1,
    observation TEXT NOT NULL,
    PRIMARY KEY (review_id, finding_id)
);
CREATE INDEX review_occurrence_comment ON review_occurrences(comment_id);

CREATE INDEX review_occurrence_finding ON review_occurrences(finding_id);

-- Freeze prior evidence when the scope is chosen, including for retries
-- after another run has updated the same issue.
CREATE TABLE review_prior_evidence (
    review_id TEXT PRIMARY KEY REFERENCES pr_reviews(id) ON DELETE CASCADE,
    evidence TEXT NOT NULL
);
