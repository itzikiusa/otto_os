<script lang="ts">
  // A small change as the plain list it is: one row per file, checked = in the
  // commit (WipPanel shows it up to PLAIN_MAX files; larger changes, and the
  // folder view, are WipSection's). A row keeps its place when its box is
  // clicked. The panel owns every mutation; this only renders and reports.
  import type { FileChange } from '../../../lib/api/types';
  import WipFileRow from './WipFileRow.svelte';
  import { addCounts, plainPick, type LineCounts, type PlainRow, type WipSection } from './wipTree';

  interface Props {
    rows: PlainRow[];
    selected: (row: PlainRow) => boolean;
    partial: Set<string>;
    counts: Record<WipSection, LineCounts | null>;
    diffId: string;
    busy: Set<string>;
    locked: boolean;
    waiting: boolean;
    large?: Record<string, number>;
    onstage: (paths: string[], stage: boolean, row: PlainRow) => void;
    ondiscard: (row: PlainRow) => void;
    onselect: (row: PlainRow) => void;
    onmenu: (e: MouseEvent, c: FileChange, row: PlainRow) => void;
  }
  let { rows, selected, partial, counts, diffId, busy, locked, waiting, large, onstage, ondiscard, onselect, onmenu }: Props = $props();

  let anchor: string | null = null;
  function toggle(row: PlainRow, shift: boolean): void {
    const stage = row.section !== 'staged';
    const paths = plainPick(rows, row.id, anchor, shift, stage);
    anchor = row.id;
    onstage(paths, stage, row);
  }
  const stat = (r: PlainRow) => {
    const own = counts[r.section]?.get(r.file.change.path);
    return r.mixed ? addCounts(own, counts.staged?.get(r.file.change.path)) : own;
  };
</script>

<ul class="wp-rows wp-plain" aria-label="Changed files">
  {#each rows as row (row.id)}
    {@const path = row.file.change.path}
    <li data-wp-section={row.section}>
      <!-- A box whose request is in flight stays enabled, so the keyboard keeps
           its place; the panel ignores a second click on it. -->
      <WipFileRow
        file={row.file} section={row.section} dir={row.dir} mixed={row.mixed}
        selected={selected(row)} partial={partial.has(path)} stat={stat(row)} large={large?.[path]}
        disabled={locked} waiting={waiting && busy.has(path)} {diffId}
        onstage={(shift) => toggle(row, shift)}
        onselect={() => onselect(row)}
        ondiscard={() => ondiscard(row)}
        onmenu={(e, c) => onmenu(e, c, row)}
      />
    </li>
  {/each}
</ul>

<style>
  /* Few rows: a little taller than the grouped view's at either density. Touch
     keeps the finger-sized rows (wipRows.css). */
  @media (min-width: 1025px) and (pointer: fine) {
    .wp-plain { --wp-row-h: calc(var(--git-file-height, 29px) + 3px); }
  }
  .wp-plain {
    margin: 0;
    padding-block-end: 4px;
    padding-inline: 8px;
    list-style: none;
  }
</style>
