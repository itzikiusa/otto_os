<script lang="ts">
  // Promote skill modal extracted from RunDetail.svelte: shows candidate diff,
  // categorized deterministic/held-out promote-gate checks, and root override.
  import type { EvalIteration, PromoteGate } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import PromoteDiffPreview from './PromoteDiffPreview.svelte';
  import type { CategorizedGateReasons } from './blindedPairMath';
  import { skillContent } from './runDetailHelpers';

  interface Props {
    open: boolean;
    canPromote: boolean;
    promoteIter: EvalIteration | null;
    promoteSource: 'tested' | 'improved';
    promoteName: string;
    promoteNameError: string;
    promoteForce: boolean;
    promoteGate: PromoteGate | null;
    categorizedGateReasons: CategorizedGateReasons | null;
    gateLoading: boolean;
    gateError: boolean;
    promoting: boolean;
    onclose: () => void;
    onnamechange: (name: string) => void;
    onsourcechange: (source: 'tested' | 'improved') => void;
    onforcechange: (force: boolean) => void;
    onconfirm: () => void;
  }

  let {
    open,
    canPromote,
    promoteIter,
    promoteSource,
    promoteName,
    promoteNameError,
    promoteForce,
    promoteGate,
    categorizedGateReasons,
    gateLoading,
    gateError,
    promoting,
    onclose,
    onnamechange,
    onsourcechange,
    onforcechange,
    onconfirm,
  }: Props = $props();
</script>

{#if open && canPromote}
  <Modal title="Promote skill to library" width={640} {onclose}>
    {#snippet children()}
      <p class="pm-lede">
        Saves this {promoteSource === 'improved' ? 'improved' : 'tested'} skill into the Otto library
        under the name below (overwrites an existing skill of that name).
      </p>
      <label class="pm-label" for="promote-name">Library skill name</label>
      <input
        dir="auto"
        id="promote-name"
        class="input"
        value={promoteName}
        oninput={(e) => onnamechange((e.currentTarget as HTMLInputElement).value)}
        placeholder="my-skill"
        aria-invalid={!!promoteNameError}
        aria-describedby="promote-name-err"
      />
      {#if promoteNameError}<p class="pm-err" id="promote-name-err">{promoteNameError}</p>{/if}
      {#if promoteIter?.skill_after}
        <div class="pm-src-toggle">
          <label class="pm-toggle" class:on={promoteSource === 'tested'}>
            <input
              type="radio"
              name="promote-src"
              checked={promoteSource === 'tested'}
              onchange={() => onsourcechange('tested')}
            />
            Tested version
          </label>
          <label class="pm-toggle" class:on={promoteSource === 'improved'}>
            <input
              type="radio"
              name="promote-src"
              checked={promoteSource === 'improved'}
              onchange={() => onsourcechange('improved')}
            />
            Improved version
          </label>
        </div>
      {/if}

      {#if promoteIter}
        <PromoteDiffPreview
          name={promoteName}
          candidate={skillContent(promoteIter, promoteSource)}
          invalidName={!!promoteNameError}
        />
      {/if}

      <div class="pm-gate" data-testid="promote-gate">
        {#if gateLoading}
          <p class="pm-muted">
            <span class="spinner" style="--spinner-size: 10px" aria-hidden="true"></span> Checking the promote gate…
          </p>
        {:else if gateError}
          <p class="pm-muted">Couldn’t check the promote gate here — Otto checks it again when you promote.</p>
        {:else if promoteGate}
          {#if promoteGate.allowed}
            <p class="pm-gate-ok" data-testid="gate-ok">
              <Icon name="check" size={12} /> Gate passed — score {promoteGate.score.toFixed(0)} ≥ {promoteGate.threshold.toFixed(0)}, proof {promoteGate.proof_status || 'n/a'}.
            </p>
          {:else}
            <p class="pm-gate-bad" data-testid="gate-blocked">
              <Icon name="warning" size={12} /> Promotion blocked — previous library revision kept intact:
            </p>
            {#if categorizedGateReasons}
              {#if categorizedGateReasons.deterministic.length > 0}
                <p class="pm-gate-cat">Deterministic checks</p>
                <ul class="pm-reasons">
                  {#each categorizedGateReasons.deterministic as r, ri (ri)}<li>{r}</li>{/each}
                </ul>
              {/if}
              {#if categorizedGateReasons.heldOut.length > 0}
                <p class="pm-gate-cat">Held-out task split</p>
                <ul class="pm-reasons">
                  {#each categorizedGateReasons.heldOut as r, ri (ri)}<li>{r}</li>{/each}
                </ul>
              {/if}
              {#if categorizedGateReasons.other.length > 0}
                <ul class="pm-reasons">
                  {#each categorizedGateReasons.other as r, ri (ri)}<li>{r}</li>{/each}
                </ul>
              {/if}
            {:else}
              <ul class="pm-reasons">
                {#each promoteGate.reasons as r, ri (ri)}<li>{r}</li>{/each}
              </ul>
            {/if}
            {#if canPromote}
              <label class="pm-force-row">
                <input
                  type="checkbox"
                  checked={promoteForce}
                  onchange={(e) => onforcechange((e.currentTarget as HTMLInputElement).checked)}
                  data-testid="promote-force"
                />
                Force promote anyway (root override — audited, waives proof)
              </label>
            {/if}
          {/if}
        {/if}
      </div>
    {/snippet}
    {#snippet footer()}
      <button class="btn" onclick={onclose}>Cancel</button>
      <button
        class="btn primary"
        disabled={promoting || !promoteName.trim() || !!promoteNameError || (promoteGate != null && !promoteGate.allowed && !promoteForce)}
        onclick={onconfirm}
        data-testid="promote-confirm"
      >
        {promoting ? 'Saving…' : promoteGate && !promoteGate.allowed && promoteForce ? 'Force promote' : 'Promote'}
      </button>
    {/snippet}
  </Modal>
{/if}

<style>
  .pm-lede {
    margin: 0 0 10px;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.5;
  }
  .pm-label {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
    display: block;
    margin-block-end: 4px;
  }
  .pm-err {
    margin: 4px 0 0;
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .pm-src-toggle {
    display: flex;
    gap: 8px;
    margin-block-start: 10px;
  }
  .pm-toggle {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 4px 10px;
    border: 1px solid var(--border);
    border-radius: 999px;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .pm-toggle.on {
    background: var(--accent-soft);
    border-color: var(--accent-line);
    color: var(--accent-text);
  }
  .pm-gate {
    margin-block-start: 12px;
    border-block-start: 1px solid var(--border);
    padding-block-start: 10px;
  }
  .pm-muted {
    padding: 8px 0;
    color: var(--text-dim);
    font-size: var(--fs-s);
    margin: 0;
  }
  .pm-gate-ok {
    color: var(--success);
    font-size: var(--fs-s);
    margin: 0;
  }
  .pm-gate-bad {
    color: var(--danger);
    font-size: var(--fs-s);
    margin: 0 0 4px;
    font-weight: 600;
  }
  .pm-gate-cat {
    margin: 6px 0 2px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: .06em;
  }
  .pm-reasons {
    margin: 0 0 8px;
    padding-inline-start: 18px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .pm-force-row {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
