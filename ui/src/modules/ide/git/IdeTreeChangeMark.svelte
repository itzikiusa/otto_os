<script lang="ts">
  // What changed below a closed folder, on its own row right after the name: the one changed
  // file's path, or how many. One click goes there. The folders in front of a long path shorten
  // first, the file name last.
  import type { TreeChangeMark } from './ideTreeChangeMarks';

  const { mark, onclick }: { mark: TreeChangeMark; onclick: () => void } = $props();
</script>

<!-- For the pointer. A tree may only hold rows, so the row itself (↑ ↓) says what changed in
     its description, and its Shift+F10 menu lists the files. -->
<button type="button" class="chg" tabindex="-1" aria-hidden="true" dir="ltr" data-git={mark.letter} aria-label={mark.label} data-tree-tip={mark.tip} data-testid="ide-tree-change-mark" {onclick}>
  {#if mark.lead}<span class="chg-lead">{mark.lead}</span>{/if}<span class="chg-text">{mark.text}</span>{#if mark.note}<span class="chg-note">{mark.note}</span>{/if}
</button>

<style>
  .chg {
    position: relative; z-index: 1; /* above the row button's stretched hit area */
    display: inline-flex; align-items: center; flex: 0 4 auto; min-inline-size: min(12ch, 45%);
    block-size: 100%; padding: 0 6px; border: 0; border-radius: var(--radius-s); background: none;
    color: var(--warning); font: inherit; font-size: var(--fs-xs); line-height: 1.2; white-space: nowrap; cursor: pointer;
  }
  .chg:hover { background: var(--hover); text-decoration: underline; }
  .chg[data-git='A'], .chg[data-git='U'] { color: var(--success); }
  .chg[data-git='D'], .chg[data-git='C'] { color: var(--danger); }
  .chg-lead, .chg-text { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: pre; }
  .chg-lead { flex: 0 1000 auto; }
  .chg-text { flex: 0 1 auto; }
  .chg-note { flex: none; margin-inline-start: 4px; color: var(--text-dim); }
  @media (pointer: coarse) {
    .chg { min-inline-size: var(--hit-min); font-size: var(--fs-s); }
  }
</style>
