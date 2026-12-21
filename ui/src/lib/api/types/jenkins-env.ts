// Jenkins — versions per environment (contract: docs/contracts/api.md
// "Jenkins — versions per environment"; Rust: otto-jenkins `envs.rs`).

export interface JenkinsEnvPreset {
  name: string;
  /** Branch template, `{name}` / `{project}` fillers; may be a constant (`main`). */
  branch: string;
  /** Folder or file inside the repository (template); empty = root. */
  path?: string;
  argocd_app?: string;
}

export interface JenkinsEnvPresetSet {
  name: string;
  deploy_repo: string;
  version_file: string;
  /** Dotted key in the version file; "" = the commit subject. */
  version_key: string;
  presets: JenkinsEnvPreset[];
}

/** A job's link; every optional field overrides the preset set. */
export interface JenkinsJobLink {
  deploy_name: string;
  project?: string;
  source_repo?: string;
  /** The service's folder in a monorepo source repository (template). */
  source_path?: string;
  /** "Name contains" words, comma-separated, case-insensitive. */
  releases_filter?: string;
  deploy_repo?: string;
  version_file?: string;
  version_key?: string;
  /** Replaces the preset list as a whole. */
  environments?: JenkinsEnvPreset[];
}

export interface JenkinsEnvConfig {
  presets: JenkinsEnvPresetSet | null;
  /** Linked jobs by full name; a job absent here has no Environments tab. */
  links: Record<string, JenkinsJobLink>;
}

export interface JenkinsEnvResolved {
  name: string;
  branch: string;
  path: string;
  /** Where the version is read. */
  version_path: string;
  /** Branch + path on GitHub / GitLab / Bitbucket; absent for other hosts. */
  web_url?: string;
  argocd_app?: string;
}

export interface JenkinsEnvResolvedLink {
  deploy_repo: string;
  version_file: string;
  version_key: string;
  environments: JenkinsEnvResolved[];
  source_repo?: string;
  source_path?: string;
  releases_filter: string;
}

export interface JenkinsEnvCommit {
  sha: string;
  subject: string;
  author: string;
  /** RFC 3339 committer date. */
  date: string;
}

export interface JenkinsEnvRow extends JenkinsEnvResolved {
  /** The branch head (what Argo CD syncs). */
  commit?: JenkinsEnvCommit;
  /** With a path: the newest commit that touched it (a folder per environment). */
  changed?: JenkinsEnvCommit;
  introduced?: JenkinsEnvCommit;
  version_note?: string;
  version?: string;
  build?: number;
  source_commit?: string;
  /** That source commit (its author: whose change this is), from the source
   *  repository's cache; absent while the cache lacks it. */
  source?: JenkinsEnvCommit;
  error?: string;
}

export interface JenkinsEnvironments {
  job: string;
  link: JenkinsEnvResolvedLink;
  rows: JenkinsEnvRow[];
  /** When the daemon's read landed (a saved answer: an earlier read). */
  read_at: string;
  /** A saved answer with a read behind it: ask again with `fresh=1` for its result. */
  refreshing: boolean;
}

export interface JenkinsEnvCompare {
  from: JenkinsEnvRow;
  to: JenkinsEnvRow;
  /** Unified diff of the version file, `to` → `from`. */
  diff: string;
  source?: {
    repo: string;
    /** In `from`'s version and not in `to`'s, newest first. */
    ahead: JenkinsEnvCommit[];
    behind: JenkinsEnvCommit[];
    note?: string;
    /** With an empty releases filter and many branches: which were searched. */
    limited?: string;
  };
}

export interface JenkinsEnvSourceRef {
  name: string;
  kind: 'branch' | 'tag';
  commit: string;
  /** RFC 3339: an annotated tag's date, else its commit's committer date;
   *  absent when the daemon could not fetch them (the list is then by name). */
  date?: string;
}

export interface JenkinsEnvSources {
  repo: string;
  filter: string;
  refs: JenkinsEnvSourceRef[];
  truncated: boolean;
  /** The asked `commits` (rows' `source_commit`) the cache holds. */
  commits?: Record<string, JenkinsEnvCommit>;
  read_at: string;
  /** As in `JenkinsEnvironments`. */
  refreshing: boolean;
}
