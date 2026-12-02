-- Covering indexes for Vault graph assembly (all_graph_links + all_note_tags)
-- and local-graph ghost/tag neighborhood lookups. Purely additive and rollback-safe.

CREATE INDEX IF NOT EXISTS idx_vault_links_graph
    ON vault_links(vault_id, src_path, dst_path, raw_target);

CREATE INDEX IF NOT EXISTS idx_vault_tags_vault_path_tag
    ON vault_tags(vault_id, path, tag);
