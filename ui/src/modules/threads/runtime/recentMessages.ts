// A fresh start can carry a human-reviewed excerpt of a stopped thread.
// Read the loaded projection only, and never cross the last reset or handoff.
// Keep a generous margin below the daemon's 128 KiB per-context limit even
// for CJK and supplementary characters (<= 3 UTF-8 bytes per UTF-16 unit).
import type { RuntimeProjection } from './projection';
import type { ComposerContext } from './composerContext';

const MESSAGE_LIMIT = 12;
const MESSAGE_UNITS = 8_000;
export const EXCERPT_UNITS = 32_000;

export function recentMessages(p: Pick<RuntimeProjection, 'items' | 'turns' | 'hasOlder'>): {
  count: number;
  text: string;
  limited: boolean;
} {
  const completed = new Set(p.turns.filter(t => t.status === 'completed' && t.origin !== 'agent').map(t => t.id));
  const blocks: string[] = [];
  let available = EXCERPT_UNITS;
  let limited = false;
  let boundary = false;
  for (let i = p.items.length - 1; i >= 0; i--) {
    const item = p.items[i];
    if (item.type === 'session_boundary') {
      boundary = true;
      break;
    }
    if (!item.turn_id || item.parent_item_id || !completed.has(item.turn_id) || item.status !== 'completed') continue;
    if (item.type !== 'user_message' && item.type !== 'assistant_message') continue;
    if (item.type === 'assistant_message' && item.streaming) continue;
    const body = item.text.trim();
    if (!body) continue;
    if (blocks.length === MESSAGE_LIMIT || available < 160) { limited = true; break; }
    const label = item.type === 'user_message' ? 'User' : 'Assistant';
    const space = Math.min(MESSAGE_UNITS, available - label.length - 4);
    // Clip on a code point boundary. The visible marker is also sent.
    let text = body;
    if (body.length > space) {
      const marker = '\n[… excerpt ends here]';
      text = body.slice(0, space - marker.length).replace(/[\uD800-\uDBFF]$/, '') + marker;
      limited = true;
    }
    const block = label + ':\n' + text;
    blocks.push(block);
    available -= block.length + 2;
  }
  return { count: blocks.length, text: blocks.reverse().join('\n\n'), limited: limited || (!boundary && p.hasOlder) };
}

/** One replaceable, removable chip. No hidden history or side-effecting
 *  command is inserted into the draft text. */
export function recentContext(sessionId: string, text: string): ComposerContext {
  return { id: 'recovery:' + sessionId, kind: 'diff', label: 'Recent messages', text: text.trim() };
}
