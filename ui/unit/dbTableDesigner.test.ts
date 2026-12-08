import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { DbColumnDef } from '../src/lib/api/types.ts';
import { designerProblem, designerSql, engineTypes, idRow, indexEditSql, newRow, isGenerated, pgIndexFromDef, pgIndexHasExtras, rowsFromColumns, seedDefault, type DesignerRow } from '../src/modules/database/table-designer-sql.ts';

// The Table Designer's ALTER generators against real `information_schema` /
// catalog shapes (S16-302): MySQL reports defaults UNQUOTED, and its
// CHANGE COLUMN restates the whole column.

const col = (c: Partial<DbColumnDef> & { name: string; data_type: string }): DbColumnDef => ({ nullable: true, ...c });

function alter(engine: 'mysql' | 'postgres' | 'clickhouse', columns: DbColumnDef[], edit: (rows: DesignerRow[]) => void): string {
  const rows = rowsFromColumns(engine, columns);
  edit(rows);
  return designerSql({ engine, tableRef: engine === 'postgres' ? '"public"."t"' : '`shop`.`t`', columns, rows, indexes: [], fks: [] });
}

test('MySQL: string defaults are re-emitted as literals on rename', () => {
  const status = col({ name: 'status', data_type: 'varchar(20)', nullable: false, default: 'pending', collation: 'utf8mb4_0900_ai_ci' });
  const sql = alter('mysql', [status], (r) => (r[0].name = 'state'));
  assert.equal(sql, "ALTER TABLE `shop`.`t`\n  CHANGE COLUMN `status` `state` varchar(20) COLLATE utf8mb4_0900_ai_ci NOT NULL DEFAULT 'pending';");
  // A space and a quote inside the default survive too.
  assert.equal(seedDefault('mysql', col({ name: 'x', data_type: 'varchar(20)', default: "in progress's" })), "'in progress''s'");
});

test('MySQL: an empty-string default is kept, not dropped', () => {
  const note = col({ name: 'note', data_type: 'varchar(50)', nullable: false, default: '' });
  const sql = alter('mysql', [note], (r) => (r[0].notNull = false));
  assert.match(sql, /CHANGE COLUMN `note` `note` varchar\(50\) NULL DEFAULT '';$/m);
});

test('MySQL: expression, timestamp and numeric defaults', () => {
  assert.equal(seedDefault('mysql', col({ name: 'id', data_type: 'char(36)', default: 'uuid()', extra: 'DEFAULT_GENERATED' })), '(uuid())');
  assert.equal(
    seedDefault('mysql', col({ name: 'at', data_type: 'timestamp', default: 'CURRENT_TIMESTAMP', extra: 'DEFAULT_GENERATED on update CURRENT_TIMESTAMP' })),
    'CURRENT_TIMESTAMP',
  );
  assert.equal(seedDefault('mysql', col({ name: 'n', data_type: 'int', default: '0' })), '0');
  assert.equal(seedDefault('mysql', col({ name: 'f', data_type: 'bit(3)', default: "b'101'" })), "b'101'");
  // A numeric-looking default on a text column stays a string.
  assert.equal(seedDefault('mysql', col({ name: 's', data_type: 'varchar(5)', default: '42' })), "'42'");
  assert.equal(seedDefault('mysql', col({ name: 's', data_type: 'varchar(5)', default: null })), '');
  // The expression default + ON UPDATE are restated (DEFAULT_GENERATED is not DDL).
  const at = col({ name: 'at', data_type: 'timestamp', nullable: false, default: 'CURRENT_TIMESTAMP', extra: 'DEFAULT_GENERATED on update CURRENT_TIMESTAMP' });
  assert.equal(
    alter('mysql', [at], (r) => (r[0].name = 'updated_at')),
    'ALTER TABLE `shop`.`t`\n  CHANGE COLUMN `at` `updated_at` timestamp NOT NULL DEFAULT CURRENT_TIMESTAMP on update CURRENT_TIMESTAMP;',
  );
});

test('MySQL: collation and comment are restated; untouched columns emit nothing', () => {
  const code = col({ name: 'code', data_type: 'varchar(10)', default: null, collation: 'utf8mb4_bin', comment: "it's C:\\x" });
  const sql = alter('mysql', [code], (r) => (r[0].name = 'sku'));
  assert.equal(sql, "ALTER TABLE `shop`.`t`\n  CHANGE COLUMN `code` `sku` varchar(10) COLLATE utf8mb4_bin NULL COMMENT 'it''s C:\\\\x';");
  // Changing the type to a non-string type drops the (now invalid) collation.
  assert.doesNotMatch(alter('mysql', [code], (r) => (r[0].type = 'int')), /COLLATE/);
  // Seeding then generating with no edit is a no-op even for '' / quoted defaults.
  assert.equal(alter('mysql', [code, col({ name: 'n', data_type: 'varchar(5)', default: '' })], () => {}), '');
});

test('Postgres and ClickHouse defaults are already expressions', () => {
  const pg = col({ name: 'status', data_type: 'character varying', nullable: false, default: "'pending'::character varying" });
  assert.equal(
    alter('postgres', [pg], (r) => (r[0].name = 'state')),
    'ALTER TABLE "public"."t" RENAME COLUMN "status" TO "state";',
  );
  assert.equal(
    alter('postgres', [pg], (r) => (r[0].def = '')),
    'ALTER TABLE "public"."t" ALTER COLUMN "status" DROP DEFAULT;',
  );
  const ch = col({ name: 'ts', data_type: 'DateTime', default: 'now()' });
  assert.equal(
    alter('clickhouse', [ch], (r) => (r[0].type = "DateTime('UTC')")),
    "ALTER TABLE `shop`.`t`\n  MODIFY COLUMN `ts` DateTime('UTC') DEFAULT now();",
  );
});

test('Postgres type change is one ALTER with USING, the default carried across (C-371)', () => {
  const n = col({ name: 'n', data_type: 'text' });
  assert.equal(
    alter('postgres', [n], (r) => (r[0].type = 'integer')),
    'ALTER TABLE "public"."t" ALTER COLUMN "n" TYPE integer USING "n"::integer;',
  );
  const s = col({ name: 's', data_type: 'text', default: "'0'::text" });
  assert.equal(
    alter('postgres', [s], (r) => {
      r[0].type = 'integer';
      r[0].def = '0';
    }),
    'ALTER TABLE "public"."t" ALTER COLUMN "s" DROP DEFAULT, ALTER COLUMN "s" TYPE integer USING "s"::integer, ALTER COLUMN "s" SET DEFAULT 0;',
  );
  // Type change and an emptied default: dropped in the same statement, never re-set.
  assert.equal(
    alter('postgres', [s], (r) => {
      r[0].type = 'integer';
      r[0].def = '';
    }),
    'ALTER TABLE "public"."t" ALTER COLUMN "s" DROP DEFAULT, ALTER COLUMN "s" TYPE integer USING "s"::integer;',
  );
});

test('ClickHouse: clearing a default emits REMOVE DEFAULT (C-372)', () => {
  const ch = col({ name: 'ts', data_type: 'DateTime', default: 'now()' });
  assert.equal(alter('clickhouse', [ch], (r) => (r[0].def = '')), 'ALTER TABLE `shop`.`t`\n  MODIFY COLUMN `ts` REMOVE DEFAULT;');
  assert.equal(
    alter('clickhouse', [ch], (r) => {
      r[0].def = '';
      r[0].type = "DateTime('UTC')";
    }),
    "ALTER TABLE `shop`.`t`\n  MODIFY COLUMN `ts` DateTime('UTC'),\n  MODIFY COLUMN `ts` REMOVE DEFAULT;",
  );
});

test('MySQL: a generated column is renamed with RENAME COLUMN, never restated (C-373)', () => {
  const g = col({ name: 'full', data_type: 'varchar(80)', extra: 'VIRTUAL GENERATED' });
  assert.ok(isGenerated('mysql', g));
  assert.ok(!isGenerated('mysql', col({ name: 'at', data_type: 'timestamp', extra: 'DEFAULT_GENERATED' })));
  const sql = alter('mysql', [g], (r) => (r[0].name = 'full_name'));
  assert.equal(sql, 'ALTER TABLE `shop`.`t`\n  RENAME COLUMN `full` TO `full_name`;');
  assert.doesNotMatch(sql, /GENERATED|CHANGE COLUMN/);
  // Type / default edits on it are not emitted (the row shows them read-only).
  assert.equal(alter('mysql', [col({ ...g, extra: 'STORED GENERATED' })], (r) => (r[0].type = 'text')), '');
});

test('Postgres index edit keeps expression, INCLUDE and ordering parts (C-366)', () => {
  const expr = 'CREATE UNIQUE INDEX users_email ON public.users USING btree (lower((email)::text)) WHERE (deleted_at IS NULL)';
  assert.ok(pgIndexHasExtras(expr));
  assert.equal(
    pgIndexFromDef(expr, '"users_email_ci"', true),
    'CREATE UNIQUE INDEX "users_email_ci" ON public.users USING btree (lower((email)::text)) WHERE (deleted_at IS NULL);',
  );
  const inc = 'CREATE INDEX "Ord Idx" ON public.orders USING btree (customer_id DESC NULLS LAST) INCLUDE (total)';
  assert.ok(pgIndexHasExtras(inc));
  assert.equal(pgIndexFromDef(inc, '"ord_idx"', false), 'CREATE INDEX "ord_idx" ON public.orders USING btree (customer_id DESC NULLS LAST) INCLUDE (total);');
  assert.ok(pgIndexHasExtras('CREATE INDEX t ON public.t USING btree (name text_pattern_ops)'));
  assert.ok(pgIndexHasExtras('CREATE INDEX t ON public.t USING btree (a) WITH (fillfactor=70)'));
  // Plain keys (and a predicate with parens) are representable.
  assert.ok(!pgIndexHasExtras('CREATE INDEX t ON public.t USING btree (a, "B c") WHERE (a > 0)'));
});

test('Index edit is atomic: one MySQL ALTER, a Postgres transaction, a rename when only the name changed (C-369)', () => {
  const my = {
    tableRef: '`shop`.`orders`',
    idxRef: '`idx_status`',
    oldName: 'idx_status',
    newName: 'idx_status',
    drop: 'ALTER TABLE `shop`.`orders` DROP INDEX `idx_status`;',
    create: 'CREATE UNIQUE INDEX `idx_status` ON `shop`.`orders` (`status`, `id`);',
    renameOnly: false,
  };
  assert.equal(indexEditSql('mysql', my), 'ALTER TABLE `shop`.`orders` DROP INDEX `idx_status`,\n  ADD UNIQUE INDEX `idx_status` (`status`, `id`);');
  assert.equal(
    indexEditSql('mysql', { ...my, newName: 'by_status', renameOnly: true }),
    'ALTER TABLE `shop`.`orders` RENAME INDEX `idx_status` TO `by_status`;',
  );
  const pg = {
    tableRef: '"public"."orders"',
    idxRef: '"public"."idx_status"',
    oldName: 'idx_status',
    newName: 'by_status',
    drop: 'DROP INDEX "public"."idx_status";',
    create: 'CREATE INDEX "by_status" ON "public"."orders" ("status");',
    renameOnly: false,
  };
  assert.equal(indexEditSql('postgres', pg), `BEGIN;\n${pg.drop}\n${pg.create}\nCOMMIT;`);
  assert.equal(indexEditSql('postgres', { ...pg, renameOnly: true }), 'ALTER INDEX "public"."idx_status" RENAME TO "by_status";');
  // Mongo keeps its two calls.
  assert.equal(indexEditSql('mongodb', { ...pg, drop: 'd', create: 'c' }), 'd\nc');
});

test('Primary key and auto-increment in the designer (C-365)', () => {
  const id = col({ name: 'id', data_type: 'int', nullable: false, key: 'PRI', extra: 'auto_increment' });
  const code = col({ name: 'code', data_type: 'int', nullable: false });
  // Seeded from the metadata: a rename keeps AUTO_INCREMENT exactly once.
  assert.equal(alter('mysql', [id], (r) => (r[0].name = 'pk')), 'ALTER TABLE `shop`.`t`\n  CHANGE COLUMN `id` `pk` int NOT NULL AUTO_INCREMENT;');
  // A composite key: drop the old key and add the new one in the same ALTER.
  assert.equal(
    alter('mysql', [id, code], (r) => (r[1].pk = true)),
    'ALTER TABLE `shop`.`t`\n  DROP PRIMARY KEY,\n  ADD PRIMARY KEY (`id`, `code`);',
  );
  const pgRows = rowsFromColumns('postgres', [col({ name: 'id', data_type: 'integer', nullable: false, key: 'PRI' }), code]);
  pgRows[1].pk = true;
  pgRows[1].autoInc = true;
  pgRows[0].autoInc = false;
  assert.equal(
    designerSql({ engine: 'postgres', tableRef: '"public"."t"', columns: [col({ name: 'id', data_type: 'integer', nullable: false, key: 'PRI' }), code], rows: pgRows, indexes: [], fks: [], pkName: 't_pkey' }),
    [
      'ALTER TABLE "public"."t" ALTER COLUMN "code" ADD GENERATED BY DEFAULT AS IDENTITY;',
      'ALTER TABLE "public"."t" DROP CONSTRAINT "t_pkey";',
      'ALTER TABLE "public"."t" ADD PRIMARY KEY ("id", "code");',
    ].join('\n'),
  );
  // The rules: one auto-increment column, and only on an integer type.
  const a = { ...newRow(), name: 'a', type: 'int', autoInc: true };
  assert.equal(designerProblem([a, { ...a, name: 'b' }]), 'Only one auto-increment column per table.');
  assert.match(designerProblem([{ ...a, type: 'varchar(10)' }]) ?? '', /integer type \(a\)/);
  assert.equal(designerProblem([a, { ...a, name: 'b', drop: true }]), null);
  assert.equal(designerSql({ engine: 'mysql', tableRef: 't', columns: [], rows: [a, { ...a, name: 'b' }], indexes: [], fks: [], create: true }), '');
});

test('CREATE TABLE per engine from the designer (C-367)', () => {
  const rows = (e: 'mysql' | 'postgres' | 'clickhouse') => [idRow(e), { ...newRow(), name: 'email', type: e === 'clickhouse' ? 'String' : 'varchar(200)', notNull: true }];
  const make = (e: 'mysql' | 'postgres' | 'clickhouse', ref: string) =>
    designerSql({ engine: e, tableRef: ref, columns: [], rows: rows(e), indexes: [{ name: 'by_email', cols: 'email', unique: true }], fks: [], create: true });
  assert.equal(
    make('mysql', '`shop`.`users`'),
    'CREATE TABLE `shop`.`users` (\n  `id` BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,\n  `email` varchar(200) NOT NULL,\n  PRIMARY KEY (`id`),\n  UNIQUE INDEX `by_email` (`email`)\n);',
  );
  assert.equal(
    make('postgres', '"public"."users"'),
    'CREATE TABLE "public"."users" (\n  "id" bigint NOT NULL GENERATED BY DEFAULT AS IDENTITY,\n  "email" varchar(200) NOT NULL,\n  PRIMARY KEY ("id")\n);\nCREATE UNIQUE INDEX "by_email" ON "public"."users" ("email");',
  );
  assert.equal(
    make('clickhouse', '`shop`.`users`'),
    'CREATE TABLE `shop`.`users` (\n  `id` UInt64,\n  `email` String\n)\nENGINE = MergeTree\nORDER BY (`id`);',
  );
  assert.equal(designerSql({ engine: 'mysql', tableRef: 't', columns: [], rows: [newRow()], indexes: [], fks: [], create: true }), '', 'no named column, nothing to create');
});

test('the type picker lists each engine’s types (C-370)', () => {
  assert.ok(engineTypes('mysql').includes('VARCHAR(255)'));
  assert.ok(engineTypes('postgres').includes('jsonb'));
  assert.ok(engineTypes('clickhouse').includes('LowCardinality(String)'));
  assert.ok(!engineTypes('postgres').some((t) => /unsigned|UInt/i.test(t)), 'no foreign types');
  // Every suggested integer type passes the auto-increment rule; the others do not.
  for (const e of ['mysql', 'postgres'] as const) {
    assert.equal(designerProblem([{ ...newRow(), type: engineTypes(e)[0], autoInc: true }]), null);
    assert.notEqual(designerProblem([{ ...newRow(), type: engineTypes(e).find((t) => /text/i.test(t))!, autoInc: true }]), null);
  }
});
