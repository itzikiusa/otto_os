<script module lang="ts">
  // A quick return to this sheet makes its last success message obsolete.
  let lastSaveNotice: number | undefined;
</script>

<script lang="ts">
  // Skills Lab → Evaluator → ⋯ → Evaluator defaults: the validations, improver
  // agent, iterations and validation passes pre-filled into the start form
  // (was Settings → Skills evaluator; that route now opens this sheet).
  import { onMount } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { toastError } from '../../lib/toastError';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { confirmer } from '../../lib/confirm.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { skillsEvalApi } from '../../lib/api/skillsEval';
  import type { SkillEvalConfig, SkillEvalValidationCfg } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import { agentProviders, defaultAgentProvider, harnessLabel } from '../../lib/providers';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';

  let { onclose }: { onclose: () => void } = $props();

  const providerOpts = $derived(agentProviders());

  let cfg: SkillEvalConfig | null = $state(null);
  let loading = $state(true);
  let loadError = $state('');
  let saving = $state(false);
  // Last loaded/saved form, so Save stays disabled until something changed.
  let savedKey = $state('');
  function formKey(c: SkillEvalConfig): string {
    return JSON.stringify([c.iterations, c.validator_passes, c.improver.provider, c.validations]);
  }
  const dirty = $derived(!!cfg && formKey(cfg) !== savedKey);
  // Leaving the page with unsaved edits asks first; so does closing the sheet.
  $effect(() => guardUnsaved(() => dirty, { what: 'the evaluator defaults' }));
  // Inline validation (not a toast): every validation needs a name, criteria
  // and at least one CLI, and the numbers must be in range.
  const formError = $derived.by(() => {
    if (!cfg) return '';
    const whole = (n: unknown, lo: number, hi: number) => typeof n === 'number' && Number.isInteger(n) && n >= lo && n <= hi;
    if (!whole(cfg.iterations, 1, 10)) return 'Iterations must be a whole number from 1 to 10.';
    if (!whole(cfg.validator_passes, 1, 3)) return 'Validation passes must be a whole number from 1 to 3.';
    const i = cfg.validations.findIndex((v) => !v.name.trim() || !v.criteria.trim());
    if (i >= 0) return `Validation ${i + 1} needs a name and criteria.`;
    const j = cfg.validations.findIndex((v) => v.providers.length === 0);
    if (j >= 0) return `Validation “${cfg.validations[j].name || j + 1}” needs at least one agent CLI.`;
    return '';
  });

  onMount(() => {
    if (lastSaveNotice !== undefined) toasts.dismiss(lastSaveNotice);
    lastSaveNotice = undefined;
    void load();
    // Keep feedback, including failed saves, clear of Cancel and Save.
    return toasts.setPhoneLift(92);
  });

  async function load(): Promise<void> {
    loading = true;
    loadError = '';
    try {
      cfg = await skillsEvalApi.getConfig();
      savedKey = formKey(cfg);
    } catch (e) {
      loadError = loadErrorText(e);
    } finally {
      loading = false;
    }
  }

  function addValidation(): void {
    if (!cfg) return;
    cfg.validations = [
      ...cfg.validations,
      { name: '', criteria: '', providers: [defaultAgentProvider()], model: '' },
    ];
  }
  function removeValidation(i: number): void {
    if (!cfg) return;
    cfg.validations = cfg.validations.filter((_, idx) => idx !== i);
  }
  function toggleProvider(i: number, p: string): void {
    if (!cfg) return;
    const v = cfg.validations[i];
    const next = v.providers.includes(p)
      ? v.providers.filter((x) => x !== p)
      : [...v.providers, p];
    cfg.validations = cfg.validations.map((vv, idx) => (idx === i ? { ...vv, providers: next } : vv));
  }

  async function save(): Promise<void> {
    if (!cfg || saving || formError || !dirty) return;
    saving = true;
    try {
      // Spread the loaded config first: PUT stores the body as-is and serde
      // fills anything missing with its default, so sending only the fields
      // on this page silently reset weights, promote_min_score,
      // require_proof_pass and the default test/lint commands on every save.
      const body: SkillEvalConfig = {
        ...$state.snapshot(cfg),
        validations: cfg.validations.map((v: SkillEvalValidationCfg) => ({
          name: v.name.trim(),
          criteria: v.criteria.trim(),
          providers: v.providers,
          model: v.model ?? '',
        })),
        improver: { provider: cfg.improver.provider, model: cfg.improver.model ?? '' },
        iterations: Math.max(1, Math.min(10, Math.floor(cfg.iterations))),
        validator_passes: Math.max(1, Math.min(3, Math.floor(cfg.validator_passes))),
      };
      cfg = await skillsEvalApi.putConfig(body);
      savedKey = formKey(cfg);
      lastSaveNotice = toasts.success('Skills evaluator defaults saved', 'New runs start from these.');
      onclose();
    } catch (e) {
      toastError('Couldn’t save the evaluator defaults', e);
    } finally {
      saving = false;
    }
  }

  async function close(): Promise<void> {
    if (saving) return;
    if (dirty && !(await confirmer.ask('Your changes to the evaluator defaults are not saved.', { title: 'Discard unsaved changes?', danger: true, confirmLabel: 'Discard', cancelLabel: 'Keep editing' }))) return;
    onclose();
  }
</script>

<Modal title="Evaluator defaults" width={640} height={620} onclose={close} dismissable={!saving}>
  <p class="intro">Each validation runs as its own agent (one per CLI selected); the improver edits the skill between iterations. New runs in the Evaluator start from these, and you can change them per run.</p>
  <div class="eval-body" data-testid="eval-defaults" inert={saving} aria-busy={saving}>
  {#if !cfg}
    <LoadState what="Skills evaluator defaults" {loading} error={loadError} empty onretry={() => void load()} rows={3} />
  {:else}
    {#if formError}
      <p class="form-note error" use:announceShown={formError}>{formError}</p>
    {:else if dirty}
      <p class="form-note unsaved">Unsaved changes — Save to apply them.</p>
    {/if}
    <h2 class="section-title">Run</h2>
    <section class="card row3">
      <div class="field">
        <label for="sv-iter">Iterations</label>
        <input id="sv-iter" class="input" type="number" min="1" max="10" bind:value={cfg.iterations} />
        <span class="hint">1–10</span>
      </div>
      <div class="field">
        <label for="sv-passes">Validation passes</label>
        <input id="sv-passes" class="input" type="number" min="1" max="3" bind:value={cfg.validator_passes} />
        <span class="hint">1–3</span>
      </div>
      <div class="field">
        <label for="sv-imp">Improver agent</label>
        <select id="sv-imp" class="input" bind:value={cfg.improver.provider}>
          {#each providerOpts as p (p)}<option value={p}>{harnessLabel(p)}</option>{/each}
        </select>
        <span class="hint">Runs with the provider’s default model.</span>
      </div>
    </section>

    <section class="block">
      <div class="block-head">
        <h2 class="section-title">Default validations <span class="count">{cfg.validations.length}</span></h2>
        <span class="grow"></span>
        <button class="btn small" data-icon="plus" onclick={addValidation}><Icon name="plus" size={12} /> Add validation</button>
      </div>
      {#each cfg.validations as v, i (i)}
        <div class="val card">
          <div class="val-row">
            <div class="field grow">
              <label for={`sv-name-${i}`}>Name</label>
              <input dir="auto"
                id={`sv-name-${i}`}
                class="input"
                placeholder="logging"
                spellcheck="false"
                autocomplete="off"
                bind:value={v.name}
              />
            </div>
            <button
              class="icon-btn danger-icon val-remove"
              onclick={() => removeValidation(i)}
              aria-label={`Remove validation ${v.name || i + 1}`}
              title={`Remove validation ${v.name || i + 1}`}
            >
              <Icon name="trash" size={14} />
            </button>
          </div>
          <div class="field">
            <label for={`sv-crit-${i}`}>Passes when</label>
            <textarea dir="auto"
              id={`sv-crit-${i}`}
              class="grow input val-textarea"
              style:--min-rows={3}
              placeholder="Logs use the skill’s conventions and never leak secrets."
              bind:value={v.criteria}
            ></textarea>
          </div>
          <div class="field">
          <span class="lbl" id={`sv-clis-${i}`}>Run on</span>
          <div class="chips" role="group" aria-labelledby={`sv-clis-${i}`}>
            {#each providerOpts as p (p)}
              <button
                type="button"
                class="pill-toggle"
                class:on={v.providers.includes(p)}
                aria-pressed={v.providers.includes(p)}
                onclick={() => toggleProvider(i, p)}
              >
                {#if v.providers.includes(p)}<Icon name="check" size={12} />{/if}<span>{harnessLabel(p)}</span>
              </button>
            {/each}
          </div>
          </div>
        </div>
      {:else}
        <div class="empty">
          No default validations. Runs will only use the ones you add in the start form.
        </div>
      {/each}
    </section>
  {/if}
  </div>
  {#snippet footer()}
    <button class="btn" onclick={close} disabled={saving}>Cancel</button>
    <button
      class="btn primary"
      disabled={!cfg || saving || !dirty || !!formError}
      title={formError || (dirty ? 'Save these defaults' : 'No unsaved changes')}
      onclick={save}
    >
      {saving ? 'Saving…' : 'Save'}
    </button>
  {/snippet}
</Modal>

<style>
  .intro {
    margin: 0 0 12px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .form-note {
    margin: 0 0 12px;
    font-size: var(--fs-s);
  }
  .form-note.unsaved {
    color: var(--warning);
  }
  .form-note.error {
    color: var(--danger);
  }
  .row3 {
    display: grid;
    grid-template-columns: 140px 140px minmax(0, 240px);
    gap: 16px;
    padding: 12px 16px;
  }
  .row3 .field {
    margin: 0;
  }
  .hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .block {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .block-head {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 18px;
  }
  .block-head .section-title {
    margin: 0;
  }
  .count {
    font-weight: 500;
    letter-spacing: 0;
  }
  .lbl {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
  }
  .val .field {
    margin: 0;
  }
  .val-row {
    display: flex;
    gap: 8px;
    align-items: flex-end;
  }
  .val-remove {
    margin-bottom: 1px;
  }
  .val {
    padding: 12px 16px 14px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .pill-toggle :global(svg) {
    flex-shrink: 0;
  }
  .danger-icon:hover {
    color: var(--danger);
  }
  .val-textarea {
    resize: vertical;
    font-size: var(--fs-s);
  }
  .empty {
    padding: 16px;
    border: 1px dashed var(--border);
    border-radius: var(--radius-m);
    font-size: var(--fs-s);
    color: var(--text-dim);
    text-align: center;
  }
  .grow:not(textarea) {
    flex: 1;
    min-width: 0;
  }
  @media (max-width: 640px) {
    .row3 {
      grid-template-columns: 1fr 1fr;
    }
  }
</style>
