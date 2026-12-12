import type { TelemetryOperation } from '../../lib/api/types/telemetry';

// The overview is already bounded and grouped by component + operation.
// Filter the full response before paging so a module beyond page one remains
// discoverable. Keep an absent selection through polling and window changes.
export function operationTable(
  operations: readonly TelemetryOperation[],
  component: string,
  slowMs: number | null,
  requestedPage: number,
) {
  const modules = new Set(operations.map((op) => op.component));
  if (component) modules.add(component);
  const matching = operations.filter((op) =>
    (!component || op.component === component) && (slowMs === null || op.p95_ms >= slowMs),
  );
  if (slowMs !== null) matching.sort((a, b) => b.p95_ms - a.p95_ms);
  const pages = Math.max(1, Math.ceil(matching.length / 50));
  const page = Math.min(requestedPage, pages - 1);
  return { modules: [...modules].sort(), rows: matching.slice(page * 50, (page + 1) * 50), page, pages };
}
