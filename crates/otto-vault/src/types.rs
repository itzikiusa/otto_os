//! DTOs for the Vault v3 docs home. Everything here mirrors
//! `ui/src/lib/api/types.ts` (contracts-first — `docs/contracts/api.md`).

use serde::{Deserialize, Serialize};

/// A registered vault: a local directory of markdown files. Files are the
/// source of truth; the DB rows are a derived, rebuildable index.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultRec {
    pub id: i64,
    pub ws_id: String,
    pub name: String,
    pub root_path: String,
    pub okf: bool,
    pub created_at: String,
    pub last_scan_at: Option<String>,
    pub scan_state: String,
    pub notes: i64,
    pub links: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultStatus {
    /// Opaque change token; stable across unchanged scans, changes after restart.
    #[serde(default)]
    pub generation: Option<String>,
    /// Opaque graph-shape token: changes only when links, titles, tags, OKF
    /// types or the note set change — a body-only save keeps it, so graph
    /// views refetch on this rather than `generation`.
    #[serde(default)]
    pub graph_generation: Option<String>,
    pub id: i64,
    pub scan_state: String,
    pub last_scan_at: Option<String>,
    pub notes: i64,
    pub links: i64,
    pub unresolved: i64,
    pub tags: i64,
    pub attachments: i64,
    /// Recovery dirs (`.otto-history`, `.trash`) the vault's git repo ALREADY
    /// tracks: the `.gitignore` Otto writes only stops NEW files, so private
    /// note history committed before it keeps being pushed (S7-07). The UI
    /// shows `git rm --cached -r <dir>`. Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracked_recovery: Vec<String>,
    /// Present only while the full-text index is incomplete (rebuilding
    /// after an upgrade or an explicit rebuild): search still answers, from
    /// the part indexed so far. Omitted when the index is complete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_index: Option<SearchIndexStatus>,
}

/// Progress of an incomplete full-text index or an active blue/green rebuild.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchIndexStatus {
    /// `rebuilding` while the background rebuild runs; `pending` when notes
    /// are missing from the index and the rebuild has not started yet;
    /// `ready` when complete.
    pub state: String,
    /// Notes in the full-text index (or staging slot during a blue/green rebuild) so far.
    pub indexed: i64,
    /// Notes in the vault.
    pub total: i64,
    /// `true` when the previous complete index slot is still serving active
    /// searches uninterrupted while a fresh slot rebuilds in the background.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serving_previous_complete: Option<bool>,
    /// RFC3339 timestamp of when the currently serving complete index was built.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_index_at: Option<String>,
    /// Age in seconds of the currently serving complete index (when known).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_index_age_secs: Option<i64>,
    /// Monotonic generation number of the active index slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<i64>,
}

/// `POST …/search` with `with_index: true`: the hits plus, while the index
/// is incomplete, how much of the vault they were drawn from.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchPage {
    pub hits: Vec<SearchHit>,
    /// `None` = the index is complete; otherwise the hits may be missing
    /// notes that are not indexed yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<SearchIndexStatus>,
}

/// `POST …/attachment` result: the saved file and the embed to insert.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultAttachment {
    /// Vault-relative path of the new file (never an existing one).
    pub path: String,
    pub size: i64,
    /// The embed in the vault's link style, e.g. `![[attachments/x.png]]`.
    pub embed: String,
}

/// One entry of a lazy directory listing (folders first, then notes/files).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    pub path: String,
    /// `dir` | `note` | `file`
    pub kind: String,
    /// Direct children count for dirs; 0 otherwise.
    pub children: i64,
    pub title: Option<String>,
    pub okf_type: Option<String>,
    pub reserved: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirListing {
    pub path: String,
    pub entries: Vec<DirEntry>,
}

/// A heading inside a note (outline + anchor targets).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Heading {
    pub level: u8,
    pub text: String,
    pub line: u32,
}

/// Whether the note's body participates in the derived content index.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ContentIndexStatus {
    #[default]
    Full,
    SizeLimited,
}
impl ContentIndexStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::SizeLimited => "size_limited",
        }
    }
}

/// Indexed metadata of a note (everything except the raw markdown).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NoteMeta {
    pub path: String,
    pub title: String,
    pub okf_type: Option<String>,
    pub description: Option<String>,
    pub frontmatter: serde_json::Value,
    pub tags: Vec<String>,
    pub aliases: Vec<String>,
    pub headings: Vec<Heading>,
    pub word_count: i64,
    pub size: i64,
    pub hash: String,
    pub reserved: bool,
    pub has_frontmatter: bool,
    pub parse_error: bool,
    #[serde(default)]
    pub content_index_status: ContentIndexStatus,
}

/// An outgoing link of a note.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OutgoingLink {
    pub raw_target: String,
    pub dst_path: Option<String>,
    pub kind: String, // wiki | md | embed
    pub anchor: Option<String>,
    pub alias: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NoteFull {
    pub meta: NoteMeta,
    pub raw: String,
    pub outgoing: Vec<OutgoingLink>,
}

/// Metadata returned after writing a guarded, non-Markdown text artifact.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultTextFile {
    pub path: String,
    pub size: i64,
    pub hash: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct WriteTextFileReq {
    pub path: String,
    pub content: String,
    #[serde(default)]
    pub if_hash: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Backlink {
    pub path: String,
    pub title: String,
    /// A short context snippet around the mention.
    pub context: String,
    pub kind: String,
}

/// `GET …/backlinks?with_total=true`: one page of backlinks (ordered by
/// source path, then link kind) and how many there are in all.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BacklinkPage {
    pub backlinks: Vec<Backlink>,
    pub total: u64,
    pub offset: usize,
    pub limit: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RenameResult {
    pub from: String,
    pub to: String,
    /// Number of links rewritten in OTHER notes.
    pub links_updated: i64,
    /// Sources whose links could not be rewritten (the move itself still
    /// succeeded and the index was refreshed). Empty on a clean rename.
    #[serde(default)]
    pub links_failed: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SearchReq {
    pub query: String,
    pub tag: Option<String>,
    pub path_prefix: Option<String>,
    pub okf_type: Option<String>,
    pub limit: usize,
    /// Answer `{hits, index}` instead of the bare hit array, so a caller can
    /// tell a partial result (index still rebuilding) from a complete one.
    pub with_index: bool,
}

/// Caller-side options for [`crate::VaultEngine::search_with_opts`] and
/// [`crate::VaultEngine::search_page_with_opts`].
#[derive(Clone, Copy, Debug)]
pub struct SearchOpts {
    /// When `false`, skip reading matched `.md` files from disk to build FTS
    /// snippets (`hit.snippet` stays empty). Useful for callers like global ⌘K
    /// search that display only title + path.
    pub include_snippets: bool,
}

impl Default for SearchOpts {
    fn default() -> Self {
        Self {
            include_snippets: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchHit {
    pub path: String,
    pub title: String,
    pub snippet: String,
    pub score: f32,
    pub reserved: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SwitchHit {
    pub path: String,
    pub title: String,
    /// The alias that matched (insert `[[path|alias]]`), if any.
    pub alias: Option<String>,
    pub score: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TagCount {
    pub tag: String,
    pub count: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct GraphOpts {
    /// `full` (default) | `local`
    pub mode: String,
    /// Focus note for `local` mode.
    pub path: Option<String>,
    /// BFS depth for `local` mode (1..=3, default 1).
    pub depth: usize,
    /// Include tag nodes.
    pub tags: bool,
    /// Include orphan notes (no links either way). Default true.
    pub orphans: Option<bool>,
    /// Include reserved files (index.md / log.md). Default false.
    pub reserved: bool,
    /// Include unresolved link targets as ghost nodes.
    pub ghosts: bool,
    /// Server-side edge budget for `full` mode (default 2_000_000).
    pub edge_budget: usize,
}

/// Compact wire format: parallel arrays for nodes, a flat `[src,dst,...]`
/// index-pair array for edges. `flags` bit 0 = ghost (unresolved), bit 1 =
/// tag node, bit 2 = reserved, bit 3 = attachment.
///
/// `types`/`services`/`tag_*` are the per-node attributes the client filters and
/// groups on — they are indices into the parallel `*_labels` tables, so the wire
/// stays compact on a 9k-note vault. Tags are CSR-encoded: node `i` owns
/// `tag_ids[tag_off[i]..tag_off[i + 1]]`, and `tag_off` has `n + 1` entries.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GraphPayload {
    pub paths: Vec<String>,
    pub titles: Vec<String>,
    /// Normalized OKF frontmatter type per node (case-folded into one bucket).
    pub types: Vec<u16>,
    pub type_labels: Vec<String>,
    /// Top-level folder per node — the repo/service bundle in an OKF vault.
    pub services: Vec<u16>,
    pub service_labels: Vec<String>,
    pub tag_off: Vec<u32>,
    pub tag_ids: Vec<u16>,
    pub tag_labels: Vec<String>,
    pub flags: Vec<u8>,
    pub edges: Vec<u32>,
    /// A cap left nodes or links out: the full graph's edge budget, or the
    /// local graph's node/link caps (the nearest notes win).
    pub truncated: bool,
    /// When `truncated` in `local` mode: the notes the walk found before it
    /// stopped — at least this many are in the neighbourhood.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_nodes: Option<u64>,
    /// When `truncated`: the links among the walked notes (local) or in
    /// the vault (full) before the cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_edges: Option<u64>,
}

/// Synthetic attribute buckets for nodes that are not notes, and for notes
/// whose frontmatter carries no `type`.
pub const TYPE_UNTYPED: &str = "untyped";
pub const TYPE_GHOST: &str = "unresolved";
pub const TYPE_TAG: &str = "tag";
pub const SERVICE_ROOT: &str = "/";
pub const SERVICE_GHOST: &str = "unresolved";
pub const SERVICE_TAGS: &str = "tags";

pub const NODE_GHOST: u8 = 1;
pub const NODE_TAG: u8 = 2;
pub const NODE_RESERVED: u8 = 4;
pub const NODE_ATTACHMENT: u8 = 8;

/// One OKF conformance finding.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct OkfFinding {
    /// `E1` no/unparseable frontmatter · `E2` missing/empty `type` · `E3`
    /// reserved-file structure · `W1` missing title/description · `W2` broken
    /// internal link · `W3` no content-change timestamp · `W4` directory missing index.md ·
    /// `W5` log dates not ISO.
    pub rule: String,
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OkfReport {
    pub conformant: bool,
    pub errors: Vec<OkfFinding>,
    pub warnings: Vec<OkfFinding>,
    pub checked_notes: i64,
}

/// A recoverable write, stored with its before/after bytes in .otto-history.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultRevision {
    pub id: String,
    pub path: String,
    pub created_at: String,
    pub before_hash: Option<String>,
    pub after_hash: String,
    pub reason: String,
    /// False means the snapshots were saved but the write was not confirmed.
    pub committed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultRevisionDetail {
    #[serde(flatten)]
    pub revision: VaultRevision,
    pub before: Option<String>,
    pub after: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultTrashEntry {
    pub id: String,
    pub original_path: String,
    pub stored_path: String,
    pub deleted_at: String,
    pub kind: String,
}

// ---------------------------------------------------------------------------
// OT-31.01 — OKF source claims, verifications & code-change impact tracing
// ---------------------------------------------------------------------------

/// One parsed entry from OKF frontmatter `sources[]`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OkfSourceClaim {
    /// File path, glob, URI (`otto://…` / `https://…`), or scope descriptor.
    pub resource: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    /// Optional heading / section inside this note that this source backs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// Optional explicit claim summary backed by this source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<String>,
    /// Optional source revision (git SHA, tag, or version) at verification time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

/// One parsed entry from OKF frontmatter `verified` / `verified[]`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OkfVerification {
    pub by: String,
    pub at: String,
    /// Optional section/heading scope verified by this entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

/// One paragraph (or example block) extracted from a Markdown note body with
/// its heading context and any inline/comment source citations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedParagraph {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    pub paragraph_index: usize,
    pub start_line: u32,
    pub end_line: u32,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_refs: Vec<String>,
    pub is_example: bool,
}

/// A specific paragraph/claim inside a Vault note impacted by changed code paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactedClaim {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    pub paragraph_index: usize,
    pub start_line: u32,
    pub end_line: u32,
    pub excerpt: String,
    pub matched_paths: Vec<String>,
    pub matched_sources: Vec<String>,
    pub needs_review: bool,
    pub reason: String,
}

/// One Vault note impacted by a set of changed repository paths/symbols.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactedDoc {
    pub path: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub okf_type: Option<String>,
    pub matched_paths: Vec<String>,
    pub matched_sources: Vec<OkfSourceClaim>,
    pub verified: Vec<OkfVerification>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_verified_at: Option<String>,
    pub affected_claims: Vec<ImpactedClaim>,
    /// Headings/sections of verified examples or unrelated claims that remain
    /// current and do not require review for these changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unaffected_verified_sections: Vec<String>,
}

/// Result of mapping changed repository file paths to impacted Vault claims.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactReport {
    pub changed_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_symbols: Vec<String>,
    pub checked_notes: usize,
    pub impacted_docs: Vec<ImpactedDoc>,
    pub unaffected_verified_notes: usize,
}

// ---------------------------------------------------------------------------
// OT-31.02 — Recoverable concurrent external & agent bulk documentation edits
// ---------------------------------------------------------------------------

/// One note write inside a bulk/agent documentation pass.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BulkNoteWrite {
    pub path: String,
    pub content: String,
    /// SHA-256 of the note when regeneration began (empty string for new note).
    #[serde(default)]
    pub base_hash: Option<String>,
    /// Optional explicit base content for 3-way section merge. When omitted and
    /// `base_hash` is set, the engine attempts to recover the base bytes from
    /// `.otto-history/.blobs/<base_hash>`.
    #[serde(default)]
    pub base_content: Option<String>,
    /// Label recorded on snapshots & queued conflicts (e.g. `"agent"`).
    #[serde(default)]
    pub author: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BulkWriteStatus {
    Applied,
    Merged,
    ConflictQueued,
    Unchanged,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BulkWriteOutcome {
    pub path: String,
    pub status: BulkWriteStatus,
    pub disk_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_hash: Option<String>,
    pub incoming_hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preserved_external_sections: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_incoming_sections: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicting_sections: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BulkWriteBatchResult {
    pub applied: usize,
    pub merged: usize,
    pub conflicts: usize,
    pub unchanged: usize,
    pub outcomes: Vec<BulkWriteOutcome>,
}

/// Durable conflict queued in `.otto-revisions/conflicts/` when external edits
/// and bulk/agent regeneration touch overlapping sections.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultConflictEntry {
    pub id: String,
    pub path: String,
    pub created_at: String,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_hash: Option<String>,
    pub external_hash: String,
    pub incoming_hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicting_sections: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merged_independent_sections: Vec<String>,
    pub resolved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultConflictDetail {
    #[serde(flatten)]
    pub conflict: VaultConflictEntry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub external: String,
    pub incoming: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ResolveConflictReq {
    /// `"external"` | `"incoming"` | `"custom"`.
    pub choice: String,
    /// Required when `choice == "custom"`.
    #[serde(default)]
    pub content: Option<String>,
    /// Current on-disk SHA-256 hash guard.
    pub if_hash: String,
}

// ---------------------------------------------------------------------------
// OT-31.26 — `otto://` URI model & unified permission-checked knowledge search
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OttoUriKind {
    Vault,
    Memory,
    Design,
    Story,
    Canvas,
}

/// A parsed `otto://<kind>/...` cross-module reference URI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OttoUri {
    pub kind: OttoUriKind,
    /// Resource identifier (for `vault`, `<vault_id>/<path>` or `<path>`).
    pub id: String,
    /// Vault id for `otto://vault/<vault_id>/<path>`, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_id: Option<i64>,
    /// Vault-relative note/asset path for `otto://vault/...`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Version selector (`approved`, `latest`, `v<N>`) for `otto://design/...`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    /// Optional `#heading` / `#node` / `#^block` fragment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fragment: Option<String>,
    pub raw: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeSource {
    Vault,
    Memory,
    Design,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeStatus {
    Current,
    Superseded,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct KnowledgeSearchReq {
    pub query: String,
    /// Optional vault id filter; when omitted, searches all registered vaults.
    pub vault_id: Option<i64>,
    /// Optional subset of sources to query; empty = all permitted sources.
    pub sources: Vec<KnowledgeSource>,
    /// Include superseded decisions alongside current replacements (default true).
    pub include_superseded: Option<bool>,
    /// Maximum hits returned (default 30, capped at 100).
    pub limit: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KnowledgeHit {
    pub source: KnowledgeSource,
    pub uri: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_id: Option<i64>,
    pub title: String,
    pub snippet: String,
    pub status: KnowledgeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<String>,
    pub updated_at: String,
    pub score: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KnowledgeSearchResp {
    pub hits: Vec<KnowledgeHit>,
    pub searched_sources: Vec<KnowledgeSource>,
    /// Sources requested (or default) that the caller lacks RBAC permission to
    /// read. Never includes titles, snippets, or counts of restricted records.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restricted_sources: Vec<KnowledgeSource>,
}

// ---------------------------------------------------------------------------
// Pass 5 (OT-31.04 .. OT-31.25) — Vault & repository knowledge operations
// ---------------------------------------------------------------------------

/// OT-31.04 — Request to preview moving a folder or note without mutating disk.
#[derive(Clone, Debug, Deserialize)]
pub struct MovePreviewReq {
    pub from: String,
    pub to: String,
}

/// One backlink or relative link affected by a folder/note move.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AffectedBacklinkPreview {
    pub source_path: String,
    pub source_title: String,
    pub raw_target: String,
    pub current_resolved: Option<String>,
    pub proposed_target: String,
    pub new_resolved: Option<String>,
    pub kind: String,
    /// `true` when the link would point to an explicit missing target.
    pub missing_target: bool,
    pub context: String,
}

/// Result of previewing a folder or note move (OT-31.04).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FolderMovePreview {
    pub from: String,
    pub to: String,
    pub is_dir: bool,
    pub moved_notes: Vec<(String, String)>,
    pub affected_backlinks: Vec<AffectedBacklinkPreview>,
    pub internal_rewrites: Vec<AffectedBacklinkPreview>,
    pub missing_targets: Vec<String>,
}

/// OT-31.05 — Ranked disambiguation candidate for an ambiguous wikilink.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmbiguousCandidate {
    pub path: String,
    pub project: String,
    pub qualified_wikilink: String,
    pub rank_score: i32,
    pub reason: String,
}

/// One ambiguous wikilink found inside a note (OT-31.05).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmbiguousWikilink {
    pub src_path: String,
    pub raw_target: String,
    pub anchor: Option<String>,
    pub alias: Option<String>,
    pub candidates: Vec<AmbiguousCandidate>,
}

/// Request to save a qualified wikilink in place of an ambiguous one (OT-31.05).
#[derive(Clone, Debug, Deserialize)]
pub struct QualifyWikilinkReq {
    pub path: String,
    pub raw_target: String,
    pub chosen_path: String,
    #[serde(default)]
    pub preserve_alias: bool,
    #[serde(default)]
    pub if_hash: Option<String>,
}

/// Result of qualifying a wikilink (OT-31.05).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QualifyWikilinkResp {
    pub path: String,
    pub qualified_target: String,
    pub resolved_path: Option<String>,
    pub missing_target: bool,
    pub hash: String,
    pub links_rewritten: usize,
}

/// OT-31.06 — Orphan note enriched with readership telemetry before archiving.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrphanReadershipEntry {
    pub path: String,
    pub title: String,
    pub total_reads: i64,
    pub recent_reads: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_read_at: Option<String>,
    /// True when the orphan note has recent readership and warrants review
    /// before archiving.
    pub archive_caution: bool,
    pub recommendation: String,
}

/// OT-31.07 — Verification status bucket derived from OKF frontmatter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStatus {
    HumanVerified,
    MachineVerified,
    ChangedSinceVerified,
    Stale,
    Unverified,
}

/// OT-31.08 — Scope for targeted Markdown search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchScope {
    #[default]
    All,
    Headings,
    Code,
    Prose,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ScopedSearchReq {
    pub query: String,
    pub scope: SearchScope,
    pub verification: Option<String>,
    pub path_prefix: Option<String>,
    pub limit: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScopedSearchHit {
    pub path: String,
    pub title: String,
    pub scope: SearchScope,
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_lang: Option<String>,
    pub snippet: String,
    pub verification: VerificationStatus,
}

/// OT-31.09 — Provenance trace for a single paragraph to its source revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttributionLevel {
    Inline,
    Section,
    Document,
    Unattributed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParagraphProvenance {
    pub paragraph_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    pub start_line: u32,
    pub end_line: u32,
    pub excerpt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_resource: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_at: Option<String>,
    pub level: AttributionLevel,
}

/// OT-31.10 — Deleted configuration key reference audit.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ConfigKeyAuditReq {
    /// Configuration keys known to be deleted/removed.
    pub deleted_keys: Vec<String>,
    /// Optional replacement suggestions keyed by deleted key name.
    pub replacements: std::collections::HashMap<String, String>,
    /// Optional vault path prefix filter.
    pub path_prefix: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletedConfigFinding {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    pub line: u32,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<String>,
    pub excerpt: String,
    pub in_code_block: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfigKeyAuditReport {
    pub checked_notes: usize,
    pub findings: Vec<DeletedConfigFinding>,
}

/// OT-31.11 — Field-level diff between two API documentation versions.
#[derive(Clone, Debug, Deserialize)]
pub struct ApiDocDiffReq {
    /// Either vault-relative note paths (`before_path` / `after_path`) or
    /// inline markdown strings (`before_content` / `after_content`).
    #[serde(default)]
    pub before_path: Option<String>,
    #[serde(default)]
    pub after_path: Option<String>,
    #[serde(default)]
    pub before_content: Option<String>,
    #[serde(default)]
    pub after_content: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiFieldChangeKind {
    Added,
    Removed,
    TypeChanged,
    RequiredChanged,
    DescriptionChanged,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiFieldChange {
    pub scope: String,
    pub field: String,
    pub kind: ApiFieldChangeKind,
    pub breaking: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_description: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiDocDiffReport {
    pub breaking_count: usize,
    pub non_breaking_count: usize,
    pub changes: Vec<ApiFieldChange>,
}

/// OT-31.12 — Shared extraction suggestion for repeated runbook sections.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepeatedSectionOccurrence {
    pub path: String,
    pub heading: String,
    pub start_line: u32,
    pub end_line: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedExtractionSuggestion {
    pub fingerprint: String,
    pub heading: String,
    pub suggested_shared_path: String,
    pub suggested_embed: String,
    pub occurrences: Vec<RepeatedSectionOccurrence>,
    pub saved_lines: usize,
    pub preview: String,
}

/// OT-31.13 — Relative asset link validation before exporting notes.
#[derive(Clone, Debug, Deserialize)]
pub struct ValidateExportAssetsReq {
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetLinkCheck {
    pub source_path: String,
    pub line: u32,
    pub raw_link: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    pub exists: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExportAssetValidationReport {
    pub export_ready: bool,
    pub checked_notes: usize,
    pub resolved_assets: Vec<AssetLinkCheck>,
    pub broken_assets: Vec<AssetLinkCheck>,
}

/// OT-31.14 — Template upgrade keeping handwritten annotations intact.
#[derive(Clone, Debug, Deserialize)]
pub struct TemplateUpgradeReq {
    pub path: String,
    pub new_template: String,
    #[serde(default)]
    pub if_hash: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreservedAnnotation {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    pub content: String,
    pub placement: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TemplateUpgradeResp {
    pub path: String,
    pub upgraded_content: String,
    pub preserved_annotations: Vec<PreservedAnnotation>,
    pub applied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
}

/// OT-31.15 — Preview automatic frontmatter repairs before saving.
#[derive(Clone, Debug, Deserialize)]
pub struct FrontmatterRepairReq {
    pub path: String,
    #[serde(default)]
    pub content_override: Option<String>,
    #[serde(default)]
    pub if_hash: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontmatterRepairChange {
    pub field: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    pub after: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FrontmatterRepairPreview {
    pub path: String,
    pub needs_repair: bool,
    pub changes: Vec<FrontmatterRepairChange>,
    pub repaired_content: String,
    pub body_intact: bool,
}

/// Optional pre-move graph snapshot for post-move cluster comparison (OT-31.16).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GraphSnapshotInput {
    pub nodes: Vec<String>,
    pub edges: Vec<(String, String)>,
}

/// OT-31.16 — Disconnected graph clusters caused by a move/rename.
#[derive(Clone, Debug, Deserialize)]
pub struct MoveClusterImpactReq {
    pub from: String,
    pub to: String,
    /// When `false`, simulates moving without rewriting links to detect broken
    /// clusters; when `true`, inspects the post-move state assuming rewrites.
    #[serde(default)]
    pub rewrite_links: bool,
    /// Optional pre-move graph snapshot to compare against the current vault
    /// graph after an external move/rename + rescan.
    #[serde(default)]
    pub previous_snapshot: Option<GraphSnapshotInput>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisconnectedClusterReport {
    pub from: String,
    pub to: String,
    pub components_before: usize,
    pub components_after: usize,
    pub newly_disconnected_clusters: Vec<Vec<String>>,
    pub broken_edges: Vec<(String, String)>,
}

/// OT-31.17 — Graph expansion limited by relationship type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipKind {
    Wiki,
    Md,
    Embed,
    Supersedes,
    Incident,
    Source,
    Tag,
}

#[derive(Clone, Debug, Deserialize)]
pub struct GraphExpandReq {
    pub focus_path: String,
    #[serde(default = "default_expand_depth")]
    pub depth: usize,
    /// Relationship types allowed during BFS expansion. Empty = all types.
    #[serde(default)]
    pub relationships: Vec<RelationshipKind>,
}

fn default_expand_depth() -> usize {
    1
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedGraphEdge {
    pub from: String,
    pub to: String,
    pub relationship: RelationshipKind,
    pub resolved: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GraphExpandResp {
    pub focus_path: String,
    pub depth: usize,
    pub allowed_relationships: Vec<RelationshipKind>,
    pub nodes: Vec<String>,
    pub edges: Vec<TypedGraphEdge>,
}

/// OT-31.18 — Documentation coverage by repository package.
#[derive(Clone, Debug, Deserialize)]
pub struct PackageCoverageReq {
    /// Repository root directory on disk to inspect for packages.
    pub repo_root: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackageCoverageItem {
    pub package_name: String,
    pub package_path: String,
    pub ecosystem: String,
    pub total_files: usize,
    pub documented_files: usize,
    pub coverage_pct: f32,
    pub linked_notes: Vec<String>,
    pub verified_notes: usize,
    pub undocumented_files: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PackageCoverageReport {
    pub repo_root: String,
    pub packages: Vec<PackageCoverageItem>,
    pub overall_coverage_pct: f32,
}

/// OT-31.19 — Distinguish unsupported parsers from files without symbols.
#[derive(Clone, Debug, Deserialize)]
pub struct ClassifyFilesReq {
    pub repo_root: String,
    pub paths: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileSymbolScanOutcome {
    ParsedWithSymbols,
    ParsedNoSymbols,
    UnsupportedParser,
    ReadFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSymbolClassification {
    pub path: String,
    pub outcome: FileSymbolScanOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<String>,
    pub reason: String,
}

/// OT-31.20 — Explain why a referenced file was excluded from scanning.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanExclusionExplanation {
    pub path: String,
    pub excluded: bool,
    pub metadata_only: bool,
    pub rule_code: String,
    pub explanation: String,
    pub remediation: String,
}

/// OT-31.21 — Outstanding reviewer disagreements grouped by document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewerDisagreement {
    pub id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    pub reviewers: Vec<String>,
    pub summary: String,
    pub source: String,
    pub resolved: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DocumentDisagreements {
    pub path: String,
    pub title: String,
    pub open_count: usize,
    pub items: Vec<ReviewerDisagreement>,
}

/// OT-31.22 — Retry documentation generation for one failed section.
#[derive(Clone, Debug, Deserialize)]
pub struct RetrySectionReq {
    pub path: String,
    /// Unambiguous heading path (e.g. `Endpoint B > Response`) or unique heading.
    pub heading: String,
    pub replacement_body: String,
    #[serde(default)]
    pub if_hash: Option<String>,
    /// Optional 0-based heading occurrence index to disambiguate identical headings.
    #[serde(default)]
    pub section_index: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RetrySectionResp {
    pub path: String,
    pub heading: String,
    pub hash: String,
    pub untouched_sections: Vec<String>,
    pub section_replaced: bool,
}

/// OT-31.23 — Mark an archived decision superseded by a newer note.
#[derive(Clone, Debug, Deserialize)]
pub struct SupersedeDecisionReq {
    pub archived_path: String,
    pub replacement_path: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub if_hash: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SupersedeDecisionResp {
    pub archived_path: String,
    pub replacement_path: String,
    pub archived_hash: String,
    pub replacement_hash: String,
    pub replacement_exists: bool,
}

/// OT-31.24 — Link operational incidents back to a specific runbook step.
#[derive(Clone, Debug, Deserialize)]
pub struct LinkIncidentStepReq {
    pub incident_path: String,
    pub runbook_path: String,
    pub step_heading: String,
    #[serde(default)]
    pub incident_id: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunbookStepIncident {
    pub incident_path: String,
    pub incident_id: String,
    pub runbook_path: String,
    pub step_heading: String,
    pub summary: String,
    pub step_exists: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_target: Option<String>,
}

/// OT-31.25 — Printable offline bundle of selected linked procedures.
#[derive(Clone, Debug, Deserialize)]
pub struct OfflineBundleReq {
    pub paths: Vec<String>,
    #[serde(default = "default_bundle_depth")]
    pub include_linked_depth: usize,
    #[serde(default)]
    pub title: Option<String>,
}

fn default_bundle_depth() -> usize {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OfflineBundleDoc {
    pub path: String,
    pub title: String,
    pub anchor_id: String,
    pub verification: VerificationStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OfflineProcedureBundle {
    pub title: String,
    pub generated_at: String,
    pub documents: Vec<OfflineBundleDoc>,
    pub missing_targets: Vec<String>,
    pub asset_validation: ExportAssetValidationReport,
    pub markdown: String,
    pub printable_html: String,
}
