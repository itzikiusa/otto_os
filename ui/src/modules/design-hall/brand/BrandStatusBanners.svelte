<script lang="ts">
  import { announceShown } from '../../../lib/announce.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import type { BrandTokenChange, DesignVersion } from '../../../lib/api/types';
  import type { ExtendedBrandImpactResp } from './propagation';

  interface Props {
    readonly: boolean;
    newerHead: string | null;
    dirty: boolean;
    issues: string[];
    localChanges: BrandTokenChange[];
    impactFresh: boolean;
    draftImpact: ExtendedBrandImpactResp | null;
    impactError: string | null;
    bannerNote: string;
    saving: boolean;
    nextSeq: number;
    needsApproval: boolean;
    head: DesignVersion | null;
    approved: DesignVersion | null;
    canEdit: boolean;
    onload: () => void;
    onrevert: () => void;
    onopenimpact: () => void;
    onsave: () => void;
    onapprove: () => void;
  }
  let {
    readonly,
    newerHead,
    dirty,
    issues,
    localChanges,
    impactFresh,
    draftImpact,
    impactError,
    bannerNote,
    saving,
    nextSeq,
    needsApproval,
    head,
    approved,
    canEdit,
    onload,
    onrevert,
    onopenimpact,
    onsave,
    onapprove,
  }: Props = $props();
</script>

{#if readonly}
  <p class="banner neutral"><Icon name="eye" size={14} /> You can view this kit but not edit it. Ask a workspace admin for Design Hall edit access.</p>
{/if}

{#if newerHead}
  <div class="banner warn" use:announceShown={'A newer version of this kit was saved while you were editing.'}>
    <Icon name="warning" size={14} />
    <span>A newer version of this kit was saved while you were editing.</span>
    <span class="grow"></span>
    <button class="btn small" onclick={onload}>Load it (discard mine)</button>
  </div>
{/if}

{#if dirty && issues.length > 0}
  <div class="banner bad" data-testid="brand-issues" use:announceShown={`Fix ${issues.length === 1 ? 'this' : `${issues.length} problems`} before saving: ${issues[0]}`}>
    <Icon name="warning" size={14} />
    <span>Fix {issues.length === 1 ? 'this' : `${issues.length} problems`} before saving: <span class="mono">{issues[0]}</span></span>
    <span class="grow"></span>
    <button class="btn small ghost" onclick={onrevert}>Revert</button>
  </div>
{:else if dirty}
  <div class="banner info" data-testid="brand-banner" use:announceShown={bannerNote}>
    <Icon name="info" size={14} />
    <span>
      {#if localChanges.length === 0}
        Unsaved changes to logos, imagery or voice.
      {:else if impactFresh && draftImpact}
        {#if draftImpact.affected_count > 0}
          Changing {localChanges.length === 1 ? 'a token' : `${localChanges.length} tokens`} affects
          <b>{draftImpact.affected_count} {draftImpact.affected_count === 1 ? 'artifact' : 'artifacts'} in {draftImpact.affected_studio_count} {draftImpact.affected_studio_count === 1 ? 'studio' : 'studios'}</b>.
        {:else if draftImpact.artifact_count > 0}
          {localChanges.length === 1 ? 'This change doesn’t' : 'These changes don’t'} reach any of the {draftImpact.artifact_count} designs that use this kit.
        {:else}
          No designs use this kit yet — nothing else changes.
        {/if}
      {:else if impactError}
        Couldn’t check which designs use these tokens.
      {:else}
        Checking which designs use {localChanges.length === 1 ? 'this token' : 'these tokens'}…
      {/if}
    </span>
    <span class="grow"></span>
    {#if localChanges.length > 0}
      <button class="btn small" onclick={onopenimpact} data-testid="brand-preview-impact">Preview impact</button>
    {/if}
    <button class="btn small" onclick={onsave} disabled={saving} data-testid="brand-banner-save">Save as v{nextSeq}</button>
    <button class="btn small ghost" onclick={onrevert}>Revert</button>
  </div>
{:else if needsApproval && head && canEdit}
  <div class="banner neutral" data-testid="brand-approval">
    <Icon name="info" size={14} />
    <span>
      v{head.seq} is saved but not approved. Designs that follow the approved kit
      {approved ? `still use v${approved.seq}` : 'pick it up once you accept it'}.
    </span>
    <span class="grow"></span>
    <button class="btn small" onclick={onapprove}>Accept v{head.seq}</button>
  </div>
{/if}

<style>
  .banner {
    margin: 0;
    display: flex;
    align-items: center;
    gap: 10px;
    padding-block: 10px;
    padding-inline: 12px;
    border-radius: var(--radius-m);
    flex-wrap: wrap;
    font-size: var(--fs-m);
    margin-block-end: -16px;
  }
  .banner.info {
    background: var(--info-soft);
    border: 1px solid color-mix(in srgb, var(--info) 30%, transparent);
  }
  .banner.info > :global(svg) {
    color: var(--info);
  }
  .banner.bad {
    background: var(--danger-soft);
    border: 1px solid color-mix(in srgb, var(--danger) 30%, transparent);
  }
  .banner.bad > :global(svg) {
    color: var(--danger);
  }
  .banner.warn {
    background: var(--warning-soft);
    border: 1px solid color-mix(in srgb, var(--warning) 30%, transparent);
  }
  .banner.warn > :global(svg) {
    color: var(--warning);
  }
  .banner.neutral {
    background: var(--surface);
    border: 1px solid var(--border);
    color: var(--text);
  }
  .banner.neutral > :global(svg) {
    color: var(--text-dim);
  }
  .banner b {
    font-weight: 600;
  }
  .banner .mono {
    font-size: var(--fs-s);
  }
  .grow {
    flex: 1;
  }
</style>
