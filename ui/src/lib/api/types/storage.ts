// Settings → Storage (GET /admin/storage, POST /admin/storage/{id}/clean,
// PUT /admin/storage/{id}/retention). Mirrors crates/otto-server/src/storage/mod.rs.

/** `outside` = Otto's folders outside its data folder (size only). */
export type StorageGroup = 'database' | 'usage' | 'files' | 'outside';

export interface StoragePart {
  label: string;
  bytes: number;
}

export interface StorageCategory {
  id: string;
  label: string;
  group: StorageGroup;
  hint: string;
  bytes: number;
  /** Largest first, at most 12. */
  parts: StoragePart[];
  cleanable: boolean;
  /** Automatic retention in days; 0 = off. */
  retention_days: number;
}

export interface StorageReport {
  computed_at: string;
  data_dir_bytes: number;
  db_file_bytes: number;
  db_free_bytes: number;
  usage_store_bytes: number;
  usage_store_note: string | null;
  categories: StorageCategory[];
  /** Data was cleaned up since: the sizes are from before that. */
  outdated: boolean;
}

/** `GET /admin/storage?cached=true`: what a page can follow without a measurement. */
export interface StorageCached {
  /** Category id → days of automatic clean-up; 0 or absent = off. */
  retention: Record<string, number>;
  /** The last measurement, however old; `null` when there is none or one is running. */
  report: StorageReport | null;
}

export interface StorageCleanReq {
  older_than_days: number;
  dry_run?: boolean;
  confirm?: boolean;
}

export interface StorageGone {
  kind: 'rows' | 'partition' | 'folder' | 'file';
  what: string;
  count: number;
  bytes: number;
}

export interface StorageCleanReport {
  category: string;
  older_than_days: number;
  applied: boolean;
  items: StorageGone[];
  total_bytes: number;
  compaction: 'reclaimed' | 'next_restart' | null;
}

export interface StorageRetentionReq {
  days: number;
}
