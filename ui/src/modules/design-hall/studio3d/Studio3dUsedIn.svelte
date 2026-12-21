<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';
  import type { DesignArtifact } from '../../../lib/api/types';
  import { policyLabel, type LinkRow } from '../model';
  import { openArtifact } from '../nav';

  interface Props {
    artifact: DesignArtifact;
    usedIn: LinkRow[];
    seqOf: (versionId: string) => number | null;
    onlinks: () => void;
  }
  let { artifact, usedIn, seqOf, onlinks }: Props = $props();

  function usedInBadge(r: LinkRow): string {
    const pinned = r.link.pinned_version_id ? seqOf(r.link.pinned_version_id) : null;
    if (r.link.policy === 'pinned') return pinned != null ? `pinned v${pinned}` : 'pinned';
    const target = r.link.policy === 'follow_latest' ? artifact.head_seq : seqOf(artifact.approved_version_id ?? '') ?? artifact.head_seq;
    return target != null ? `v${target}` : policyLabel(r.link.policy, pinned);
  }
</script>

<section class="usedin" aria-label="Used in" data-testid="s3d-usedin">
  <div class="block-head">
    <span class="k">Used in</span>
    <button class="linkbtn" onclick={onlinks}>See links</button>
  </div>
  <ul>
    {#each usedIn.slice(0, 6) as r (r.link.id)}
      <li>
        <button class="linkbtn usedin-row" disabled={!r.other} onclick={() => r.other && openArtifact(r.other.id)}>
          <Icon name="link" size={12} /> <span class="name">{r.label}{r.link.src_node ? ` › ${r.link.src_node}` : ''}</span>
        </button>
        <span class="ver" class:pinned={r.link.policy === 'pinned'}>{usedInBadge(r)}</span>
      </li>
    {/each}
  </ul>
</section>

<style>
  .block-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .k {
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--text-dim);
  }
  .usedin {
    margin: 12px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--bg);
  }
  .usedin ul {
    list-style: none;
    margin: 8px 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .usedin li {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .linkbtn {
    border: 0;
    background: none;
    padding: 0;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .linkbtn.usedin-row {
    flex: 1;
    min-width: 0;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--text);
    text-align: start;
  }
  .linkbtn.usedin-row .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .linkbtn:disabled {
    cursor: default;
  }
  .ver {
    font-size: var(--fs-xs);
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--success-soft);
    color: var(--success);
    white-space: nowrap;
  }
  .ver.pinned {
    background: transparent;
    border: 1px solid var(--border);
    color: var(--text-dim);
  }
</style>
