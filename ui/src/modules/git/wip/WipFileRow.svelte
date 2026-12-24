<script lang="ts">
  // One changed file in the Changes list: its box (checked = in the commit),
  // the status letter, the name (opens the diff), the line counts, and Discard
  // on hover and keyboard focus. The row's menu has the rest. Rendering only.
  import type { Attachment } from 'svelte/attachments';
  import type { FileChange } from '../../../lib/api/types';
  import { rowMenu } from '../../../lib/rowMenu';
  import { INT_FMT } from '../../../lib/dateFmt';
  import Icon from '../../../lib/components/Icon.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import { KIND_LETTER, KIND_WORD, type LineCount, type TFile, type WipSection } from './wipTree';
  import './wipRows.css';

  interface Props {
    file: TFile;
    section: WipSection;
    depth?: number;
    /** The folder to show after the name ('' for none). */
    dir?: string;
    selected: boolean;
    /** Some parts are included, some are not. */
    partial: boolean;
    /** One row stands for both sides of a partial file: its box is half checked. */
    mixed?: boolean;
    stat: LineCount | undefined;
    /** Bytes, when the file is over 5 MiB (G-096). */
    large?: number;
    disabled: boolean;
    waiting: boolean;
    diffId: string;
    onstage: (shift: boolean) => void;
    onselect: () => void;
    ondiscard: () => void;
    onmenu: (e: MouseEvent, c: FileChange) => void;
  }
  let { file, section, depth = 0, dir = '', selected, partial, mixed = false, stat, large, disabled, waiting, diffId, onstage, onselect, ondiscard, onmenu }: Props = $props();

  const path = $derived(file.change.path);
  const kind = $derived(file.change.kind);
  const key = $derived(`f:${path}`);
  const included = $derived(section === 'staged');
  const verb = $derived(included ? 'Unstage' : 'Stage');
  const folder = $derived(path.endsWith('/'));
  const ext = $derived(file.name.lastIndexOf('.'));
  /** Untracked files are DELETED, the unstaged side keeps staged hunks, the staged one reverts to HEAD. */
  const discardWord = $derived(section === 'untracked' ? 'Delete' : section === 'unstaged' ? 'Discard unstaged changes to' : 'Discard changes to');
  let shift = false;

  /** The right-click menu without a `oncontextmenu` attribute on a div
   *  (`use:rowMenu` is the row's keyboard and touch way into it). */
  const contextMenu: Attachment<HTMLElement> = (el) => {
    const open = (e: MouseEvent): void => onmenu(e, file.change);
    el.addEventListener('contextmenu', open);
    return () => el.removeEventListener('contextmenu', open);
  };
  const fmt = (n: number): string => INT_FMT.format(n);
</script>

<div use:rowMenu {@attach contextMenu} class="wp-file" class:selected style:--depth={depth}>
  <label class="wp-check-hit"><input
    type="checkbox"
    class="wp-check"
    checked={included}
    indeterminate={mixed}
    {disabled}
    data-row-key={key}
    onclick={(e) => (shift = e.shiftKey)}
    onchange={(e) => { e.currentTarget.checked = included; e.currentTarget.indeterminate = mixed; onstage(shift); shift = false; }}
    title="{mixed ? 'Include the rest' : verb} (S) — Shift-click: every file from the last one clicked"
    aria-label="{verb} {folder ? 'entire folder ' : ''}{path}"
    aria-keyshortcuts="S"
  /></label>
  <button
    class="wp-name"
    data-wp-nav={key}
    onclick={onselect}
    title={file.change.orig_path ? `${file.change.orig_path} → ${path}` : path}
    aria-expanded={selected}
    aria-controls={selected ? diffId : undefined}
  >
    <span class="wp-kind k-{kind}" title={KIND_WORD[kind]} aria-hidden="true">{KIND_LETTER[kind]}</span>
    <span class="sr-only">{KIND_WORD[kind]}</span>
    <span class="wp-fname" dir="ltr">{#if ext > 0}{file.name.slice(0, ext)}<wbr />{file.name.slice(ext)}{:else}{file.name}{/if}</span>
    {#if folder}<span class="wp-folder-label">Entire folder</span>{/if}
    {#if dir}<span class="wp-dir" dir="ltr">{dir}</span>{:else}<span class="wp-fill"></span>{/if}
    {#if waiting}<span class="wp-wait" title="Waiting for another git operation in this repository to finish">Waiting…</span>{/if}
    {#if partial}
      <!-- Same path in both trees: some hunks staged, some not. -->
      <span class="wp-part" title="Partially staged" data-testid="wip-partial">Partial</span>
    {/if}
    {#if large}
      <Badge tone="warn" variant="outline" label="{(large / 1048576).toFixed(0)} MB" title="Large file — leave it out (.gitignore) or track it with Git LFS before committing" testid="wip-large" />
    {/if}
    {#if stat?.incomplete}
      <span class="wp-stat" title="Line count unavailable for large or unreadable files">Unavailable</span>
    {:else if stat && (stat.added || stat.deleted)}
      <span class="wp-stat" title="{fmt(stat.added ?? 0)} added, {fmt(stat.deleted ?? 0)} deleted">
        {#if stat.added}<span>+{fmt(stat.added)}</span>{/if}
        {#if stat.deleted}<span>−{fmt(stat.deleted)}</span>{/if}
      </span>
    {:else if stat && stat.added == null}
      <span class="wp-stat">binary</span>
    {/if}
  </button>
  <button
    class="wp-discard"
    title="{discardWord} this {folder ? 'entire folder' : 'file'}… (X)"
    aria-keyshortcuts="X"
    aria-label="{section === 'untracked' ? 'Delete' : 'Discard'} {path}"
    onclick={ondiscard}
  >
    <Icon name="trash" size={12} />
  </button>
</div>
