<script lang="ts">
  // The margin beside a note: the headings with the one being read marked, the
  // notes it links to, and the way to Refine. Details (⌥⌘B) has all of it in full.
  import { confirmer } from '../../lib/confirm.svelte';
  import { linkPreview } from './previewStore.svelte';
  import { headingIsTitle } from './noteFacts';
  import { activeRow, outlineRows, pageRows } from './noteOutline';
  import { linkKey, linkLabel, uniqueOutgoing } from './noteLinks';
  import { vault } from './vault.svelte';

  interface Props {
    refineShown: boolean;
    onrefine: () => void;
    /** The full list, in Details. */
    onalllinks: () => void;
  }
  let { refineShown, onrefine, onalllinks }: Props = $props();

  const LINKS_SHOWN = 12;
  const rows = $derived(vault.note ? pageRows(outlineRows(vault.note.meta.headings), headingIsTitle(vault.note.meta)) : []);
  const active = $derived(activeRow(rows, vault.activeHeadingId));
  const links = $derived(uniqueOutgoing(vault.note?.outgoing ?? []));

  function openLink(dstPath: string | null, rawTarget: string, newTab: boolean): void {
    linkPreview.hide();
    if (dstPath) {
      if (/\.md$/i.test(dstPath)) void vault.open(dstPath, { newTab });
      else void vault.openFile(dstPath, { newTab });
      return;
    }
    const raw = rawTarget.split('#')[0]?.trim() ?? '';
    if (!raw) return;
    const p = raw.endsWith('.md') ? raw : `${raw}.md`;
    const targetVault = vault.current?.id, targetWs = vault.wsId;
    void confirmer.ask(`Create “${p}”?`, { title: 'Create note', confirmLabel: 'Create', danger: false }).then((ok) => {
      if (ok && vault.current?.id === targetVault && vault.wsId === targetWs) void vault.createNote(p, `# ${raw}\n\n`);
    });
  }
</script>

<div class="note-margin" data-testid="vault-note-margin">
  {#if rows.length}
    <section aria-label="On this page">
      <h4>On this page</h4>
      {#each rows as h (h.id)}
        <button type="button" class="m-row" class:active={h.id === active} aria-current={h.id === active ? 'location' : undefined}
          style:--in={Math.max(0, h.level - 2)} title={h.text} onclick={() => vault.scrollToHeading(h.text, h.occ, h.line)}><span dir="auto">{h.text}</span></button>
      {/each}
    </section>
  {/if}
  {#if links.length}
    <section aria-label="Links to">
      <h4>Links to</h4>
      {#each links.slice(0, LINKS_SHOWN) as o (linkKey(o))}
        <button type="button" class="m-row" class:missing={!o.dst_path}
          title={o.dst_path ?? `${o.raw_target} (missing note — click to create)`}
          onclick={(e) => openLink(o.dst_path, o.raw_target, Boolean(e.metaKey || e.ctrlKey))}
          onmouseenter={(e) => linkPreview.show(e.currentTarget, o.dst_path)} onmouseleave={() => linkPreview.hide()}
          onfocus={(e) => linkPreview.show(e.currentTarget, o.dst_path)} onblur={() => linkPreview.hide()}><span dir="auto">{linkLabel(o)}</span></button>
      {/each}
      {#if links.length > LINKS_SHOWN}<button type="button" class="m-row link" onclick={onalllinks}>Show all {links.length}</button>{/if}
    </section>
  {/if}
  <button type="button" class="m-row link" aria-pressed={refineShown} title="Ask an agent to work on this note" onclick={onrefine}>Refine with Otto</button>
</div>

<style>
  .note-margin { display: flex; flex-direction: column; gap: var(--sp-7); font-size: var(--fs-s); line-height: 1.4; }
  section { display: flex; flex-direction: column; min-inline-size: 0; }
  h4 { margin: 0 0 var(--sp-3); font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .m-row {
    display: block; inline-size: 100%; padding-block: 4px; padding-inline: calc(var(--in, 0) * 10px) 0;
    border: 0; background: none; color: var(--text-dim); font: inherit; text-align: start; cursor: pointer;
    overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  }
  .m-row:hover { color: var(--text); }
  .m-row.active, .m-row.link { color: var(--accent-text); }
  .m-row.missing { color: var(--danger); }
  .m-row.missing:hover, .m-row.link:hover { text-decoration: underline; }
</style>
