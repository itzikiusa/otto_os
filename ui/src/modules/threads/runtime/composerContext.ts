import type { FileDiff, PrComment, Repo } from '../../../lib/api/types';

/** Context is separate from the person's draft and only assembled on send. */
export interface ComposerContext {
  id: string;
  kind: 'review-comment' | 'diff';
  label: string;
  text: string;
  url?: string;
  path?: string;
  author?: string;
}

export function addComposerContext(current: readonly ComposerContext[], added: ComposerContext): ComposerContext[] {
  const index = current.findIndex((c) => c.id === added.id);
  if (index < 0) return [...current, added];
  return current.map((c, i) => i === index ? added : c);
}

export function assembleComposerMessage(text: string, context: readonly ComposerContext[]): string {
  if (!context.length) return text;
  const headerFor = (c: ComposerContext): string => {
    if (c.id.startsWith('document:')) return 'Attached text file';
    if (c.id.startsWith('thread:')) return 'Related thread excerpt';
    if (c.id.startsWith('vault:')) return 'Vault note';
    if (c.id.startsWith('file:')) return 'File context';
    if (c.id.startsWith('dir:')) return 'Folder context';
    if (c.id.startsWith('terminal:')) return 'Terminal output';
    if (c.id.startsWith('browser:')) return 'Browser page context';
    if (c.id.startsWith('notes:')) return 'Review notes on the diff';
    if (c.id.startsWith('recovery:')) return 'Previous conversation for reference';
    return c.kind === 'diff' ? 'Diff context' : 'Review conversation';
  };
  return [text, ...context.map((c) => `--- ${headerFor(c)}: ${c.label} ---\n${c.text}`)].filter(Boolean).join('\n\n');
}

export function fileMentionContext(opts: {
  path: string;
  label: string;
  isDir?: boolean;
  snippet?: string;
}): ComposerContext {
  const cleanLabel = opts.label.startsWith('@') ? opts.label : `@${opts.label}`;
  const prefix = opts.isDir ? 'dir' : 'file';
  const body = opts.isDir
    ? `Folder path: ${opts.path}`
    : opts.snippet
      ? `File path: ${opts.path}\n\n${opts.snippet}`
      : `File path: ${opts.path}`;
  return {
    id: `${prefix}:${opts.path}`,
    kind: 'diff',
    label: cleanLabel,
    path: opts.path,
    text: body,
  };
}

export function reviewCommentContext(repoId: string, prUrl: string, comment: PrComment): ComposerContext {
  const location = comment.path ? `${comment.path}${comment.line != null ? `:${comment.line}` : ''}` : 'General comment';
  function conversation(c: PrComment): string {
    const anchor = c.path ? ` (${c.path}${c.line != null ? `:${c.line}` : ''}${c.side === 'old' ? ', old side' : ''})` : '';
    return [`${c.author}${anchor}:\n${c.body}`, ...c.replies.map(conversation)].join('\n\n');
  }
  return {
    id: `review:${repoId}:${prUrl}:${comment.id}`, kind: 'review-comment',
    label: `${comment.author} · ${location}`, author: comment.author, url: prUrl,
    ...(comment.path ? { path: comment.path } : {}),
    text: `Pull request: ${prUrl}\nComment: ${comment.id}\nLocation: ${location}${comment.side === 'old' ? ' (old side)' : ''}${comment.outdated ? ' (outdated)' : ''}\n${comment.resolved ? 'Resolved conversation\n' : ''}\n${conversation(comment)}`,
  };
}

/** Text selected in a thread's terminal ("Terminal · N lines"). The draft
 *  stores kind `diff` (the daemon knows two kinds); the `terminal:` id
 *  names it. The same selection twice is one chip. */
export function terminalContext(selection: string): ComposerContext {
  const text = selection.replace(/\s+$/, '');
  const n = text.split('\n').length;
  let h = 0;
  for (let i = 0; i < text.length; i++) h = (h * 31 + text.charCodeAt(i)) | 0;
  return { id: `terminal:${text.length}:${(h >>> 0).toString(36)}`, kind: 'diff', label: `Terminal · ${n} ${n === 1 ? 'line' : 'lines'}`, text };
}

export interface BrowserAskContextInput {
  url: string;
  title?: string;
  excerpt?: string;
  marks?: readonly { id?: string; selector?: string; excerpt?: string; text?: string; comment?: string }[];
  pageText?: string;
}

function browserChipLabel(url: string, title?: string): string {
  const cleanTitle = (title ?? '').replace(/\s+/g, ' ').trim();
  let host = '';
  try {
    host = new URL(url).host;
  } catch {
    host = url.slice(0, 40);
  }
  if (cleanTitle && cleanTitle !== url) {
    const short = cleanTitle.length > 44 ? `${cleanTitle.slice(0, 43).trimEnd()}…` : cleanTitle;
    return host ? `${short} · ${host}` : short;
  }
  return `Browser · ${host || 'page'}`;
}

/** Browser Ask page context attached to a structured thread draft. Retains the
 *  source URL and selected/marked excerpt cleanly without sending anything. */
export function browserAskContext(input: BrowserAskContextInput): ComposerContext {
  const url = input.url.trim();
  const title = (input.title ?? '').replace(/\s+/g, ' ').trim();
  const excerpt = (input.excerpt ?? '').trim();
  const marks = (input.marks ?? []).filter((m) => (m.excerpt ?? m.text ?? m.comment ?? '').trim() !== '');
  const pageText = (input.pageText ?? '').trim();

  const sections: string[] = [`URL: ${url}`];
  if (title && title !== url) sections.push(`Page: ${title}`);
  if (excerpt) {
    const bounded = excerpt.length > 2_000 ? `${excerpt.slice(0, 1_999).trimEnd()}…` : excerpt;
    const quoted = bounded
      .split('\n')
      .map((line) => (line ? `> ${line}` : '>'))
      .join('\n');
    sections.push(`Excerpt:\n${quoted}`);
  }
  if (marks.length > 0) {
    const lines = marks.slice(0, 20).map((m, idx) => {
      const body = (m.text || m.excerpt || '').replace(/\s+/g, ' ').trim().slice(0, 400);
      const comment = m.comment?.trim() ? ` — Note: ${m.comment.trim()}` : '';
      const sel = m.selector?.trim() ? ` [${m.selector.trim()}]` : '';
      return `${idx + 1}.${sel} ${body}${comment}`.trim();
    });
    sections.push(`Marked passages:\n${lines.join('\n')}`);
  } else if (!excerpt && pageText) {
    const bounded = pageText.length > 4_000 ? `${pageText.slice(0, 3_999).trimEnd()}…` : pageText;
    sections.push(`Page excerpt:\n${bounded}`);
  }

  const text = sections.join('\n\n');
  let h = 0;
  const sig = `${url}\n${excerpt}\n${marks.map((m) => m.id ?? m.text ?? m.excerpt ?? '').join('|')}`;
  for (let i = 0; i < sig.length; i++) h = (h * 31 + sig.charCodeAt(i)) | 0;
  return {
    id: `browser:${sig.length}:${(h >>> 0).toString(36)}`,
    kind: 'diff',
    label: browserChipLabel(url, title),
    url,
    text,
  };
}

// Keep the stable id for matching a draft chip, but give the person and
// provider the checkout name they recognize. A remote URL isn't needed.
export type DiffRepo = Pick<Repo, 'id' | 'name'>;

export function diffHeader(repo: DiffRepo, file: FileDiff, target: string): string {
  const source = target === 'working' ? 'Working tree (uncommitted)' : target;
  const name = repo.name?.replace(/[\r\n]/g, ' ').trim() || 'Current checkout';
  const previous = file.old_path ? `\nPrevious path: ${file.old_path}` : '';
  return `Repository: ${name}\nDiff: ${source}\nFile: ${file.path}${previous}`;
}

/** Keep the displayed selection, including old/new numbering for deleted lines. */
export function diffContext(repo: DiffRepo, file: FileDiff, selection?: { hunk: number; line?: number }, target = 'working'): ComposerContext {
  const hunk = selection ? file.hunks[selection.hunk] : null;
  const line = selection?.line != null ? hunk?.lines[selection.line] : null;
  const location = line ? `${file.path}:${line.new_line ?? line.old_line ?? ''}` : file.path;
  const hunks = selection ? (hunk ? [hunk] : []) : file.hunks;
  const body = hunks.map((h) => [h.header, ...(line ? [line] : h.lines).map((l) => {
    const nums = [l.old_line != null ? `old ${l.old_line}` : '', l.new_line != null ? `new ${l.new_line}` : ''].filter(Boolean).join(', ');
    return `[${nums}] ${l.origin === 'add' ? '+' : l.origin === 'del' ? '-' : ' '}${l.content.replace(/\n$/, '')}`;
  })].join('\n')).join('\n');
  return {
    id: `diff:${repo.id}:${target}:${file.path}:${selection ? `${hunk?.header ?? selection.hunk}:${line ? `${line.origin}:${line.old_line}:${line.new_line}` : 'hunk'}` : 'file'}`,
    kind: 'diff', label: `${location}${selection && !line ? ' · hunk' : ''}`, path: file.path,
    text: `${diffHeader(repo, file, target)}\n\n${body}`,
  };
}
