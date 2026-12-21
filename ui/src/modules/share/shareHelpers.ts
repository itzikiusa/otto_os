// Pure helpers for guest & mobile SharePage (OT-36.04, 10, 11, 20).
// Plain-Node importable so unit tests verify low-data scrollback, rotation
// anchor restoration, host badge, and low-power recheck intervals directly.

import {
  LOW_DATA_SCROLLBACK_BYTES,
  LOW_DATA_SCROLLBACK_LINES,
  utf8ByteLength,
} from '../../lib/phonePair.ts';

export const SHARE_LOW_DATA_SCROLLBACK = LOW_DATA_SCROLLBACK_LINES;
export const SHARE_LOW_DATA_MAX_BYTES = LOW_DATA_SCROLLBACK_BYTES;

export interface ShareScrollbackResult {
  lines: string[];
  totalLines: number;
  omittedLines: number;
  transferredBytes: number;
  savedBytes: number;
  lowData: boolean;
}

/** Trim terminal scrollback lines in low-data mode keeping the latest tail (OT-36.10). */
export function trimShareScrollbackLines(
  lines: readonly string[],
  lowData: boolean,
  opts: { maxLines?: number; maxBytes?: number } = {},
): ShareScrollbackResult {
  const totalLines = lines.length;
  let fullBytes = 0;
  for (const l of lines) fullBytes += utf8ByteLength(l) + 1;
  if (!lowData) {
    return {
      lines: [...lines],
      totalLines,
      omittedLines: 0,
      transferredBytes: fullBytes,
      savedBytes: 0,
      lowData: false,
    };
  }
  const lineCap = Math.max(10, opts.maxLines ?? SHARE_LOW_DATA_SCROLLBACK);
  const byteCap = Math.max(1024, opts.maxBytes ?? SHARE_LOW_DATA_MAX_BYTES);
  const kept: string[] = [];
  let used = 0;
  for (let i = lines.length - 1; i >= 0 && kept.length < lineCap; i--) {
    const needed = utf8ByteLength(lines[i]) + 1;
    if (used + needed > byteCap) break;
    kept.push(lines[i]);
    used += needed;
  }
  kept.reverse();
  return {
    lines: kept,
    totalLines,
    omittedLines: Math.max(0, totalLines - kept.length),
    transferredBytes: used,
    savedBytes: Math.max(0, fullBytes - used),
    lowData: true,
  };
}

/** Format the host machine label shown beside sensitive editor controls (OT-36.04). */
export function formatShareHostLabel(origin: string, explicitHost?: string | null): string {
  if (explicitHost?.trim()) return explicitHost.trim();
  try {
    const host = new URL(origin).hostname;
    if (host && host !== '127.0.0.1' && host !== 'localhost') return host.split('.')[0] || host;
  } catch { /* fallback */ }
  return 'Host Mac';
}

/** Capture and restore a reading ratio across portrait/landscape rotation (OT-36.11). */
export function captureShareScrollRatio(scrollTop: number, scrollHeight: number, clientHeight: number): number {
  const max = Math.max(1, scrollHeight - clientHeight);
  return Math.min(1, Math.max(0, scrollTop / max));
}

export function restoreShareScrollTop(ratio: number, scrollHeight: number, clientHeight: number): number {
  const max = Math.max(0, scrollHeight - clientHeight);
  return Math.min(max, Math.max(0, Math.round(ratio * max)));
}

/** Stretch background share-access polling when low-power mode is active (OT-36.20). */
export function shareRecheckIntervalMs(lowPower: boolean): number {
  return lowPower ? 180_000 : 60_000;
}
