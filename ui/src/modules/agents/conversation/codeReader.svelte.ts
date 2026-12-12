import { baseUrl } from '../../../lib/api/client';
import type { PathLinkTarget } from '../../../lib/pathLinks/open';
import { auth } from '../../../lib/stores/auth.svelte';
import { codeWrap } from '../../../lib/stores/codeWrap.svelte';
import { viewport } from '../../../lib/stores/viewport.svelte';
import { setCodeExpanded, wrapsByDefault } from './codeBlocks';

// A late syntax highlighter can replace the entire HTML fragment. Retain
// explicit expansion across that replacement and remounting the message.
// No code, model output or DOM references go into this bounded set.
const expanded = new Set<string>();

function expansionKey(block: HTMLElement, owner: PathLinkTarget): string | null {
  const row = block.closest<HTMLElement>('[data-rt-msg], [data-turn-id], [data-rt-work]');
  if (!row || !owner.sessionId) return null;
  const pane = row.closest<HTMLElement>('[data-pane-key]')?.dataset.paneKey ?? (row.closest('.rt-embed') ? 'embed' : 'threads');
  const index = Array.prototype.indexOf.call(row.querySelectorAll('.code-block.capped'), block);
  return JSON.stringify([baseUrl(), auth.me?.id, owner.workspaceId, owner.sessionId, pane,
    row.dataset.rtMsg ?? row.dataset.turnId ?? row.dataset.rtWork, index]);
}

export function codeReader(root: () => HTMLElement | null, parts: () => string[], owner: () => PathLinkTarget) {
  $effect(() => {
    const el = root();
    if (!el || !parts().some(p => p.includes('class="code-block'))) return;
    const preference = codeWrap.preference;
    for (const block of el.querySelectorAll<HTMLElement>('.code-block:not(.streaming-fence)')) {
      const on = preference ?? wrapsByDefault(block, viewport.isPhone || viewport.short);
      block.classList.toggle('wrap', preference === true);
      block.classList.toggle('nowrap', preference === false);
      block.querySelector('[data-code-act="wrap"]')?.setAttribute('aria-pressed', String(on));
      if (block.classList.contains('capped') && expanded.size) {
        const key = expansionKey(block, owner());
        if (key && expanded.has(key)) setCodeExpanded(block, true);
      }
    }
  });
  return {
    toggleWrap(current: boolean) { codeWrap.toggle(current); },
    onExpanded(block: HTMLElement, open: boolean) {
      const key = expansionKey(block, owner());
      if (!key) return;
      expanded.delete(key);
      if (open) expanded.add(key);
      if (expanded.size > 256) expanded.delete(expanded.values().next().value!);
    },
  };
}
