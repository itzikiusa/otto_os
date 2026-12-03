import type { DbGraphTable } from '../../lib/api/types';
import { escapeHtml } from '../../lib/html.ts';

export interface ExportEdgePath {
  id: string;
  fromId: string;
  toId: string;
  d: string;
  label: string;
}

/** Measure minimum SVG card width (px) so column name + type never collide at 11px mono. */
export function measureExportCardWidth(t: DbGraphTable, minW: number): number {
  let w = Math.max(minW, t.name.length * 8 + 28);
  for (const col of t.columns) {
    const tag = col.primary_key ? 'PK ' : col.foreign_key ? 'FK ' : '';
    const needed = (tag.length + col.name.length + col.data_type.length) * 6.8 + 36;
    if (needed > w) w = Math.ceil(needed);
  }
  return Math.min(w, 560);
}

export function buildDiagramSvg(params: {
  tables: DbGraphTable[];
  positions: ReadonlyMap<string, { x: number; y: number }>;
  edges: ExportEdgePath[];
  minCardW: number;
  headerH: number;
  rowH: number;
  bodyPad: number;
  contentW: number;
  contentH: number;
  colors: { bg: string; surface: string; surface2: string; border: string; text: string; dim: string; accent: string };
}): string {
  const { tables, positions, edges, minCardW, headerH, rowH, bodyPad, colors } = params;
  const widths = new Map<string, number>();
  let maxRight = params.contentW;
  let maxBottom = params.contentH;
  for (const t of tables) {
    const pos = positions.get(t.id);
    if (!pos) continue;
    const cw = measureExportCardWidth(t, minCardW);
    widths.set(t.id, cw);
    const ch = headerH + bodyPad * 2 + Math.max(1, t.columns.length) * rowH;
    maxRight = Math.max(maxRight, pos.x + cw + 40);
    maxBottom = Math.max(maxBottom, pos.y + ch + 40);
  }

  const lines: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${maxRight}" height="${maxBottom}" viewBox="0 0 ${maxRight} ${maxBottom}">`,
    `<defs><marker id="arr" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0 0 L10 5 L0 10 z" fill="${escapeHtml(colors.accent)}"/></marker></defs>`,
    `<rect width="100%" height="100%" fill="${escapeHtml(colors.bg)}"/>`,
  ];
  for (const p of edges) {
    lines.push(`<path d="${p.d}" fill="none" stroke="${escapeHtml(colors.accent)}" stroke-width="1.6" opacity="0.8" marker-end="url(#arr)"/>`);
  }
  for (const t of tables) {
    const pos = positions.get(t.id);
    if (!pos) continue;
    const cw = widths.get(t.id) ?? minCardW;
    const ch = headerH + bodyPad * 2 + Math.max(1, t.columns.length) * rowH;
    lines.push(`<g transform="translate(${pos.x},${pos.y})">`);
    lines.push(`<rect width="${cw}" height="${ch}" rx="8" fill="${escapeHtml(colors.surface)}" stroke="${escapeHtml(colors.border)}"/>`);
    lines.push(`<rect width="${cw}" height="${headerH}" rx="8" fill="${escapeHtml(colors.surface2)}" stroke="${escapeHtml(colors.border)}"/>`);
    lines.push(`<text x="10" y="19" font-family="ui-sans-serif, system-ui, sans-serif" font-size="12" font-weight="600" fill="${escapeHtml(colors.text)}">${escapeHtml(t.name)}</text>`);
    t.columns.forEach((col, i) => {
      const y = headerH + bodyPad + i * rowH + 15;
      const tag = col.primary_key ? 'PK ' : col.foreign_key ? 'FK ' : '';
      lines.push(`<text x="10" y="${y}" font-family="ui-monospace, monospace" font-size="11" fill="${escapeHtml(col.foreign_key ? colors.accent : colors.text)}">${escapeHtml(tag + col.name)}</text>`);
      lines.push(`<text x="${cw - 10}" y="${y}" text-anchor="end" font-family="ui-monospace, monospace" font-size="11" fill="${escapeHtml(colors.dim)}">${escapeHtml(col.data_type)}</text>`);
    });
    lines.push(`</g>`);
  }
  lines.push('</svg>');
  return lines.join('\n');
}
