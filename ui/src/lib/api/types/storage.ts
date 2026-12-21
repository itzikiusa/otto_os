// Settings → Storage (GET /admin/storage, POST /admin/storage/{id}/clean,
// PUT /admin/storage/{id}/retention). Mirrors crates/otto-server/src/storage/mod.rs.

export type StorageGroup = 'database' | 'usage' | 'files';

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
  measurement_note?: string;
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
  survivors?: {
    oldest: string | null;
    exceptions_total: number;
    exceptions: { id: string; owner: string; reason: string; until: string }[];
  };
  compaction: 'reclaimed' | 'next_restart' | null;
}

export interface StorageRetentionReq {
  days: number;
}
