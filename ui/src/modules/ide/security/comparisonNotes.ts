import type { ComparisonDetails, ReportReference } from './compareReports.mjs';

export const causes = {
  unknown: 'Unresolved', scope: 'Scope', version: 'Version', policy: 'Policy',
  suppression: 'Suppression', grouping: 'Grouping', import_loss: 'Import loss',
  evidence: 'Evidence quality', disagreement: 'Confirmed disagreement',
} as const;

export type NoteSide = 'leftOnly' | 'rightOnly';
export type DifferenceNote = {
  reason: keyof typeof causes;
  explanation: string;
  evidence: string;
  owner: string;
};
export const newNote = (): DifferenceNote => ({ reason: 'unknown', explanation: '', evidence: '', owner: '' });
export const documented = (n: DifferenceNote) =>
  n.reason !== 'unknown' && !!n.explanation.trim() && !!n.evidence.trim();
export const hasNote = (n: DifferenceNote) => n.reason !== 'unknown' || !!(n.explanation || n.evidence || n.owner);
export const noteKey = (side: NoteSide, index: number) => side + '/' + index;

export type Pair = { saved: string; file: string };
export async function fileIdentity(file: Blob): Promise<string> {
  const digest = await crypto.subtle.digest('SHA-256', await file.arrayBuffer());
  return [...new Uint8Array(digest)].map(b => b.toString(16).padStart(2, '0')).join('');
}

function checkedNote(value: unknown): DifferenceNote {
  const n = value as DifferenceNote;
  if (typeof n?.reason !== 'string' || !Object.hasOwn(causes, n.reason) ||
    typeof n.explanation !== 'string' || n.explanation.length > 800 ||
    typeof n.evidence !== 'string' || n.evidence.length > 400 ||
    typeof n.owner !== 'string' || n.owner.length > 120) throw new Error('Invalid comparison note');
  return { reason: n.reason, explanation: n.explanation, evidence: n.evidence, owner: n.owner };
}

// Keep the source references and never include result messages, excerpts or full report URLs.
export function exportNotes(pair: Pair, details: ComparisonDetails, notes: ReadonlyMap<string, DifferenceNote>) {
  const entries = [];
  let documentedCount = 0;
  for (const side of ['leftOnly', 'rightOnly'] as const) {
    for (const [index, source] of details[side].entries()) {
      const note = notes.get(noteKey(side, index));
      if (!note || !hasNote(note)) continue;
      const supported = documented(note);
      if (supported) documentedCount++;
      entries.push({ side, index, source, status: supported ? 'documented' : 'unresolved', note: checkedNote(note) });
    }
  }
  return { version: 1, pair, unresolved: details.leftOnly.length + details.rightOnly.length - documentedCount, entries };
}

export function importNotes(pair: Pair, details: ComparisonDetails, value: unknown) {
  const doc = value as ReturnType<typeof exportNotes>;
  if (doc?.version !== 1 || !pair.saved || !pair.file || doc.pair?.saved !== pair.saved ||
      doc.pair.file !== pair.file || !Array.isArray(doc.entries)) throw new Error('Different comparison');
  if (doc.entries.length > details.leftOnly.length + details.rightOnly.length) throw new Error('Invalid note count');
  const notes = new Map<string, DifferenceNote>();
  for (const item of doc.entries) {
    if (!item || typeof item.side !== 'string' || !['leftOnly', 'rightOnly'].includes(item.side) || !Number.isSafeInteger(item.index)) {
      throw new Error('Invalid note position');
    }
    const key = noteKey(item.side, item.index);
    const actual: ReportReference | undefined = details[item.side][item.index];
    if (!actual || notes.has(key) || JSON.stringify(actual) !== JSON.stringify(item.source)) {
      throw new Error('Invalid note reference');
    }
    notes.set(key, checkedNote(item.note));
  }
  return notes;
}
