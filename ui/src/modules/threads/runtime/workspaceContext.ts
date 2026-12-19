// Resolve explicit workspace references to reviewable composer context.
// The source chooser handles reads. No token here ever starts an agent.
import type { DiffResp, RuntimeReplay, VaultNote } from '../../../lib/api/types';
import { newId } from '../../../lib/id.ts';
import { diffContext, type ComposerContext, type DiffRepo } from './composerContext.ts';
import { recentMessages } from './recentMessages.ts';

export type WorkspaceSource = 'changes' | 'threads' | 'vault';
export interface SourceRequest {
  source: WorkspaceSource;
  query: string;
  replacement?: string;
}

export function sourceRequest(text: string): SourceRequest | null {
  // A reserved word at the end of the draft is a request to choose a
  // source. Leave filenames, quoted examples and email addresses alone.
  const m = /(?:^|\s)@(git:diff|vault|thread:([\w-]+))\s*$/i.exec(text);
  if (!m || text.slice(0, m.index).split(/^\s*\x60\x60\x60/m).length % 2 === 0) return null;
  return {
    source: m[2] ? 'threads' : m[1].toLowerCase() === 'vault' ? 'vault' : 'changes',
    query: m[2] ?? '',
    replacement: text.slice(0, m.index).trimEnd(),
  };
}

export interface SourceRow {
  key: string;
  label: string;
  detail: string;
}

export interface ContextPreview {
  item: ComposerContext;
  limited: boolean;
}

const utf8 = new TextEncoder();
export const validExcerpt = (text: string) => !!text.trim() && utf8.encode(text).length <= 128 * 1024;

/** Ensure a very long path never invalidates a durable draft. Preserve the
 *  complete path in the text shown to the person for review. */
function preview(item: ComposerContext, limited = false): ContextPreview {
  const id = utf8.encode(item.id).length > 512 ? item.id.split(':')[0] + ':' + newId() : item.id;
  const label = item.label.replace(/[\r\n]/g, ' ');
  const short = label.length > 256 ? label.slice(0, 252).replace(/[\uD800-\uDBFF]$/, '') + '…' : label;
  let text = item.text;
  if (utf8.encode(text).length > 128 * 1024) {
    text = text.slice(0, 42_000).replace(/[\uD800-\uDBFF]$/, '') + '\n[… excerpt ends here]';
    limited = true;
  }
  return { item: { id, label: short, kind: item.kind, text }, limited };
}

export function selectedDiff(repo: DiffRepo, path: string, diff: DiffResp): ContextPreview {
  const file = diff.files.find(f => f.path === path);
  if (!file) throw new Error('This file is no longer in the working changes. Choose a different file.');
  if (file.is_binary || !file.hunks.length) throw new Error('No text diff is available. Choose a different file or paste an excerpt.');
  return preview(diffContext(repo, file), Boolean(diff.truncated || file.hunks_omitted || file.too_large));
}

export function selectedThread(row: SourceRow, replay: RuntimeReplay): ContextPreview {
  if (replay.kind !== 'snapshot') throw new Error('The conversation is still loading. Try again.');
  const tail = replay.snapshot;
  const excerpt = recentMessages({ items: tail.turn_items, turns: tail.turns, hasOlder: !!tail.has_older });
  if (!excerpt.count) throw new Error('This thread has no completed messages since its last reset.');
  return preview({ id: 'thread:' + row.key, kind: 'diff', label: row.label, text: excerpt.text }, excerpt.limited);
}

export function selectedNote(vault: { name: string; id: number }, path: string, note: VaultNote): ContextPreview {
  if (!note.raw.trim()) throw new Error('This note is empty. Choose a different note.');
  return preview({ id: 'vault:' + vault.id + ':' + path, kind: 'diff', label: vault.name + ' · ' + path, text: note.raw });
}
