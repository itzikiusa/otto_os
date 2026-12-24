-- The branch a review compared the working tree against, so "Reviewed against
-- main" is still known after a reload. Nullable: older runs never recorded it,
-- and the previous build keeps writing rows without it.
ALTER TABLE pr_reviews ADD COLUMN base_branch TEXT;
