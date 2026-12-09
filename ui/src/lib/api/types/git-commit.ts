// Contract mirror: git-commit. Part of lib/api/types (see ../types.ts, the barrel).

/** One commit's full record (`GET /repos/{id}/commits/{sha}`, G-159). */
export interface CommitDetail {
  sha: string;
  subject: string;
  /** The message after the subject line ("" when there is none). */
  body: string;
  author_name: string;
  author_email: string;
  author_date: string;
  committer_name: string;
  committer_email: string;
  committer_date: string;
  parents: string[];
}
