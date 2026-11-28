// Port for the DB Explorer's result grid and pre-run confirm, for features that run SQL
// outside it (the IDE's .sql files). lib/ never imports modules/, and one feature never
// reaches into another, so the shell binds the loaders at boot (shell/installShell.svelte.ts)
// and hosts load them through here.
import type { Component } from 'svelte';
import type { Connection, QueryResult } from './api/types';

export interface SqlResultsGridProps {
  result: QueryResult | null;
  error?: string | null;
  statement?: string;
  /** Without one the grid is read-only (no cell edits: they stay in the Explorer's review). */
  connectionId?: string | null;
  running?: boolean;
  startedAt?: number | null;
  oncancel?: () => void;
}
type GridModule = { default: Component<SqlResultsGridProps> };
export type SqlRunConnection = Pick<Connection, 'kind' | 'name' | 'environment' | 'read_only'>;
type ConfirmRun = (sql: string, conn: SqlRunConnection) => Promise<boolean>;

let grid: (() => Promise<GridModule>) | null = null;
let runConfirm: (() => Promise<ConfirmRun>) | null = null;

export function registerSqlResults(loadGrid: () => Promise<GridModule>, loadConfirm: () => Promise<ConfirmRun>): void {
  grid = loadGrid;
  runConfirm = loadConfirm;
}

export function loadSqlResultsGrid(): Promise<GridModule> {
  if (!grid) return Promise.reject(new Error('The result grid isn’t available in this window'));
  return grid();
}

/** The Explorer's pre-run confirm (an open-ended transaction, destructive SQL on an unguarded connection). */
export async function confirmSqlRun(sql: string, conn: SqlRunConnection): Promise<boolean> {
  if (!runConfirm) throw new Error('The SQL run confirm isn’t available in this window');
  const ask = await runConfirm();
  return ask(sql, conn);
}
