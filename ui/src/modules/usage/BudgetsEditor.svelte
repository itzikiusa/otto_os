<script lang="ts">
  // Budgets editor (opt-in spend caps per workspace or provider), in a sheet
  // opened from the Usage details card. A local copy of usage.budgets.config,
  // saved on demand; enforcement and hard blocking stay opt-in, and turning
  // blocking on confirms what it will refuse right away.
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { auth } from '../../lib/stores/auth.svelte';
  import { usage, type UsageBudgetConfig } from '../../lib/api/usage.svelte';
  import { ws, SCRATCH_WORKSPACE_ID } from '../../lib/stores/workspace.svelte';

  let { onclose }: { onclose: () => void } = $props();

  type WsBudgetRow = UsageBudgetConfig['workspaces'][number] & { _uid: number };
  type ProviderBudgetRow = UsageBudgetConfig['providers'][number] & { _uid: number };
  interface LocalBudgetConfig {
    task?: UsageBudgetConfig['task'];
    enforce: boolean;
    block_on_exceed: boolean;
    window_days: number;
    workspaces: WsBudgetRow[];
    providers: ProviderBudgetRow[];
  }
  let nextRowUid = 1;
  function makeInitialConfig(): LocalBudgetConfig {
    const base: UsageBudgetConfig = usage.budgets
      ? structuredClone($state.snapshot(usage.budgets.config))
      : { enforce: false, block_on_exceed: false, window_days: 30, workspaces: [], providers: [] };
    return {
      task: base.task,
      enforce: base.enforce,
      block_on_exceed: base.block_on_exceed,
      window_days: base.window_days,
      workspaces: base.workspaces.map((w) => ({ ...w, _uid: nextRowUid++ })),
      providers: base.providers.map((p) => ({ ...p, _uid: nextRowUid++ })),
    };
  }

  // svelte-ignore state_referenced_locally
  let budgetCfg: LocalBudgetConfig = $state(makeInitialConfig());
  let budgetsDirty = $state(false);
  let budgetValidated = $state(false);
  let confirming = $state(false);
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
  });
  $effect(() => guardUnsaved(() => budgetsDirty, { what: 'your budgets', allow: (to) => to === 'usage' || to.startsWith('usage/') }));
  const budgetWindowInvalid = $derived(!Number.isInteger(budgetCfg.window_days) || budgetCfg.window_days < 1 || budgetCfg.window_days > 3650);
  const duplicateProviders = $derived.by(() => {
    const seen = new Set<string>();
    const dupes = new Set<string>();
    for (const b of budgetCfg.providers) {
      if (!b.provider) continue;
      if (seen.has(b.provider)) dupes.add(b.provider);
      else seen.add(b.provider);
    }
    return dupes;
  });
  const duplicateWorkspaces = $derived.by(() => {
    const seen = new Set<string>();
    const dupes = new Set<string>();
    for (const b of budgetCfg.workspaces) {
      if (!b.workspace_id) continue;
      if (seen.has(b.workspace_id)) dupes.add(b.workspace_id);
      else seen.add(b.workspace_id);
    }
    return dupes;
  });
  const duplicateError = $derived.by(() => {
    if (duplicateProviders.size > 0) return 'Use one cap per provider. Remove the duplicate row or choose another provider.';
    if (duplicateWorkspaces.size > 0) return 'Use one cap per workspace. Remove the duplicate row or choose another workspace.';
    return '';
  });
  const budgetValidation = $derived.by(() => {
    if (budgetWindowInvalid) return 'Choose a whole number of days from 1 to 3650.';
    if ([...budgetCfg.workspaces, ...budgetCfg.providers].some((b) => b.monthly_usd != null && (!Number.isFinite(b.monthly_usd) || b.monthly_usd < 0)))
      return 'Caps must be zero or a positive amount in US dollars.';
    const task = budgetCfg.task;
    if (task && (![task.cap_usd, task.reserve_usd].every(n => Number.isFinite(n) && n >= 0.01 && n <= 1_000_000_000)
      || task.reserve_usd > task.cap_usd)) return 'Set a positive cap and a reservation between $0.01 and the cap.';
    if (duplicateError) return duplicateError;
    return '';
  });
  const hasIncompleteRows = $derived(
    budgetCfg.workspaces.some(w => !w.workspace_id || !(w.monthly_usd > 0))
      || budgetCfg.providers.some(p => !p.provider || !(p.monthly_usd > 0)),
  );
  const showValidation = $derived(Boolean(budgetValidation) && (budgetValidated || Boolean(duplicateError)));

  // Workspace name for a budget row's id; the hidden scratch workspace is not
  // in `ws.workspaces`, so name it explicitly.
  const wsName = (id: string): string => ws.workspaceById.get(id)?.name ?? (id === SCRATCH_WORKSPACE_ID ? (ws.scratch?.name ?? 'Scratch') : id);
  // Provider choices: installed CLIs + any already used.
  const providerChoices = $derived.by(() => {
    const set = new Set<string>((usage.summary?.providers ?? []).map((p) => p.provider));
    for (const t of auth.meta?.providers ?? []) set.add(t);
    return [...set].filter(Boolean);
  });

  function addWsBudget(): void {
    budgetsDirty = true;
    budgetCfg.workspaces = [...budgetCfg.workspaces, { workspace_id: '', monthly_usd: 0, _uid: nextRowUid++ }];
  }
  function addProviderBudget(): void {
    budgetsDirty = true;
    budgetCfg.providers = [...budgetCfg.providers, { provider: '', monthly_usd: 0, _uid: nextRowUid++ }];
  }
  function removeWsBudget(uid: number): void {
    budgetsDirty = true;
    budgetCfg.workspaces = budgetCfg.workspaces.filter((w) => w._uid !== uid);
  }
  function removeProviderBudget(uid: number): void {
    budgetsDirty = true;
    budgetCfg.providers = budgetCfg.providers.filter((p) => p._uid !== uid);
  }

  async function close(): Promise<void> {
    if ((typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed)) return;
    if (budgetsDirty) {
      if (typeof confirming === 'boolean') confirming = true;
      let ok = false;
      try {
        ok = await confirmer.ask('Your budget changes are not saved.', { title: 'Discard changes?', confirmLabel: 'Discard', cancelLabel: 'Keep editing', danger: true });
      } finally {
        if (typeof confirming === 'boolean') confirming = false;
      }
      if (!ok || (typeof destroyed === 'boolean' && destroyed)) return;
    }
    budgetsDirty = false;
    onclose();
  }

  async function saveBudgets(): Promise<void> {
    if (usage.savingBudgets || budgetValidation || (typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed)) return;
    const strip = (c: LocalBudgetConfig): UsageBudgetConfig => ({
      ...(c.task ? { task: { ...c.task } } : {}),
      enforce: c.enforce,
      block_on_exceed: c.block_on_exceed,
      window_days: c.window_days,
      workspaces: c.workspaces.map(({ workspace_id, monthly_usd }) => ({ workspace_id, monthly_usd })),
      providers: c.providers.map(({ provider, monthly_usd }) => ({ provider, monthly_usd })),
    });
    const wire = strip(budgetCfg);
    const submitted = JSON.stringify(wire);
    const cfg: UsageBudgetConfig = {
      ...wire,
      window_days: wire.window_days || 30,
      workspaces: wire.workspaces.filter((b) => b.workspace_id && b.monthly_usd > 0),
      providers: wire.providers.filter((b) => b.provider && b.monthly_usd > 0),
    };
    const prevBlocking = Boolean(usage.budgets?.config.enforce && usage.budgets?.config.block_on_exceed);
    const nextBlocking = Boolean(cfg.enforce && cfg.block_on_exceed);
    const changedTask = cfg.task && JSON.stringify(cfg.task) !== JSON.stringify(usage.budgets?.config.task);
    if (nextBlocking && (!prevBlocking || changedTask)) {
      const prevRows = usage.budgets?.rows ?? [];
      const sameWindow = usage.budgets?.config.window_days === cfg.window_days;
      const summarySameWindow = usage.summary?.days === cfg.window_days;
      const over: string[] = [];
      for (const w of cfg.workspaces) {
        const existing = sameWindow ? prevRows.find((r) => r.scope === 'workspace' && r.key === w.workspace_id) : undefined;
        if (existing && (typeof existing.spent_usd === 'number' ? existing.spent_usd >= w.monthly_usd : existing.exceeded)) {
          const name = wsName(w.workspace_id);
          over.push(name === w.workspace_id ? existing.label?.trim() || name : name);
        }
      }
      for (const p of cfg.providers) {
        const existing = sameWindow ? prevRows.find((r) => r.scope === 'provider' && r.key === p.provider) : undefined;
        const summarySpend = summarySameWindow ? usage.summary?.providers?.find((sp) => sp.provider === p.provider)?.cost_usd : undefined;
        const knownSpend = typeof existing?.spent_usd === 'number' ? existing.spent_usd : summarySpend;
        if (typeof knownSpend === 'number' ? knownSpend >= p.monthly_usd : Boolean(existing?.exceeded)) {
          over.push(existing?.label ?? p.provider);
        }
      }
      const detail = over.length
        ? `Already over budget and blocked immediately: ${over.join(', ')}.`
        : !sameWindow && usage.budgets?.config.window_days != null
          ? 'Spend will be recalculated for the new window, and any scope over its cap will be blocked immediately.'
          : 'New work in any scope that exceeds its cap will be refused until spend drops or the cap is raised.';
      if (typeof confirming === 'boolean') confirming = true;
      let ok = false;
      try {
        const taskDetail = cfg.task
          ? ` Each workflow, goal or Thread Flow run shares a $${cfg.task.cap_usd} cap. Each worker reserves $${cfg.task.reserve_usd}. Steps without a known model price will pause.`
          : '';
        ok = await confirmer.ask(detail + taskDetail, { title: 'Enable hard budget blocking?', confirmLabel: 'Enable blocking', danger: true });
      } finally {
        if (typeof confirming === 'boolean') confirming = false;
      }
      if (!ok || usage.savingBudgets || (typeof destroyed === 'boolean' && destroyed)) return;
    }
    // Edits made while the save was in flight stay open and unsaved.
    if ((await usage.saveBudgets(cfg)) && !(typeof destroyed === 'boolean' && destroyed) && JSON.stringify(strip(budgetCfg)) === submitted) {
      budgetsDirty = false;
      onclose();
    }
  }
</script>

<Modal title="Budgets" width={560} onclose={() => void close()}>
  <p class="dim small">Choose when Otto warns about spending or blocks new work.</p>
      <div class="budget-editor" id="usage-budget-editor">
  <label class="checkbox-row">
    <input type="checkbox" bind:checked={budgetCfg.enforce} onchange={() => (budgetsDirty = true)} />
    <span>Enforce budgets: warn prominently when a cap is exceeded</span>
  </label>
  <label class="checkbox-row" class:disabled={!budgetCfg.enforce} title={budgetCfg.enforce ? undefined : 'Turn on enforcement first'}>
    <input
      type="checkbox"
      bind:checked={budgetCfg.block_on_exceed}
      disabled={!budgetCfg.enforce}
      onchange={() => (budgetsDirty = true)}
    />
    <span>Block new work in a scope that is over its cap (otherwise warn only)</span>
  </label>
  <div class="window-row">
    <label for="budget-window">Compare spend over the last</label>
    <input
      id="budget-window"
      class="input num-in"
      type="number"
      min="1"
      max="3650"
      step="1"
      aria-invalid={budgetValidated && budgetWindowInvalid}
      aria-describedby={showValidation ? 'budget-validation' : undefined}
      onblur={() => (budgetValidated = true)}
      bind:value={budgetCfg.window_days}
      oninput={() => (budgetsDirty = true)}
    />
    <span class="dim">days</span>
  </div>

  <div class="editor-section">
    <div class="editor-head">
      <span id="budget-ws-head">Per workspace</span>
      <button class="btn small ghost" onclick={addWsBudget}><Icon name="plus" size={12} /> Add workspace cap</button>
    </div>
    {#each budgetCfg.workspaces as b (b._uid)}
      <div class="editor-line">
        <select
          class="input"
          aria-label="Workspace"
          aria-invalid={Boolean(b.workspace_id && duplicateWorkspaces.has(b.workspace_id))}
          aria-describedby={showValidation ? 'budget-validation' : undefined}
          bind:value={b.workspace_id}
          onchange={() => (budgetsDirty = true)}
        >
          <option value="">Choose a workspace…</option>
          {#each ws.workspaces as w (w.id)}
            <option value={w.id}>{w.name}</option>
          {/each}
        </select>
        <span class="usd">$</span>
        <input
          class="input num-in"
          type="number"
          min="0"
          step="1"
          placeholder="0"
          aria-label="Cap in US dollars"
          bind:value={b.monthly_usd}
          aria-invalid={budgetValidated && b.monthly_usd != null && (!Number.isFinite(b.monthly_usd) || b.monthly_usd < 0)}
          aria-describedby={showValidation ? 'budget-validation' : undefined}
          onblur={() => (budgetValidated = true)}
          oninput={() => (budgetsDirty = true)}
        />
        <button class="icon-btn rm-btn" onclick={() => removeWsBudget(b._uid)} title="Remove this cap" aria-label="Remove this workspace cap">
          <Icon name="trash" size={14} />
        </button>
      </div>
    {:else}
      <p class="dim small">No workspace caps.</p>
    {/each}
  </div>

  <div class="editor-section">
    <div class="editor-head">
      <span>Per provider</span>
      <button class="btn small ghost" onclick={addProviderBudget}><Icon name="plus" size={12} /> Add provider cap</button>
    </div>
    {#each budgetCfg.providers as b (b._uid)}
      <div class="editor-line">
        <select
          class="input"
          aria-label="Provider"
          aria-invalid={Boolean(b.provider && duplicateProviders.has(b.provider))}
          aria-describedby={showValidation ? 'budget-validation' : undefined}
          bind:value={b.provider}
          onchange={() => (budgetsDirty = true)}
        >
          <option value="">Choose a provider…</option>
          {#each providerChoices as p (p)}
            <option value={p}>{p}</option>
          {/each}
        </select>
        <span class="usd">$</span>
        <input
          class="input num-in"
          type="number"
          min="0"
          step="1"
          placeholder="0"
          aria-label="Cap in US dollars"
          bind:value={b.monthly_usd}
          aria-invalid={budgetValidated && b.monthly_usd != null && (!Number.isFinite(b.monthly_usd) || b.monthly_usd < 0)}
          aria-describedby={showValidation ? 'budget-validation' : undefined}
          onblur={() => (budgetValidated = true)}
          oninput={() => (budgetsDirty = true)}
        />
        <button class="icon-btn rm-btn" onclick={() => removeProviderBudget(b._uid)} title="Remove this cap" aria-label="Remove this provider cap">
          <Icon name="trash" size={14} />
        </button>
      </div>
    {:else}
      <p class="dim small">No provider caps.</p>
    {/each}
  </div>

  <div class="editor-section">
    <label class="checkbox-row">
      <input type="checkbox" checked={!!budgetCfg.task} onchange={e => {
        budgetCfg.task = e.currentTarget.checked ? { cap_usd: 10, reserve_usd: 1 } : undefined;
        budgetsDirty = true;
      }} />
      <span>Share a cap across workers and retries in each run</span>
    </label>
    {#if budgetCfg.task}
      <div class="task-amounts">
        <label>Run cap ($)
          <input class="input num-in" type="number" min="0.01" step="0.01" aria-describedby={showValidation ? 'budget-validation' : undefined} bind:value={budgetCfg.task.cap_usd}
            onblur={() => (budgetValidated = true)} oninput={() => (budgetsDirty = true)} />
        </label>
        <label>Reserve per step ($)
          <input class="input num-in" type="number" min="0.01" step="0.01" aria-describedby={showValidation ? 'budget-validation' : undefined} bind:value={budgetCfg.task.reserve_usd}
            onblur={() => (budgetValidated = true)} oninput={() => (budgetsDirty = true)} />
        </label>
      </div>
      <p class="dim small">Applies to workflow, goal and Thread Flow runs when blocking is on. Each step needs a priced model and structured usage. Its actual or estimated cost replaces the reservation. Running steps can spend more than reserved.</p>
    {/if}
  </div>

  {#if showValidation}<p id="budget-validation" use:announceShown={{ text: budgetValidation, assertive: true }}>{budgetValidation}</p>{/if}
  <div class="editor-actions">
    {#if hasIncompleteRows}<span class="dim small">Only rows with a scope and a positive cap are saved.</span>{/if}
    <button class="btn" onclick={close}>{budgetsDirty ? 'Discard changes' : 'Cancel'}</button>
    <button
      class="btn primary"
      disabled={usage.savingBudgets || !budgetsDirty || !!budgetValidation}
      title={budgetValidation || (budgetsDirty ? undefined : 'No changes to save')}
      onclick={saveBudgets}
    >
      {usage.savingBudgets ? 'Saving…' : 'Save budgets'}
    </button>
  </div>
      </div>
</Modal>

<style>
  .budget-editor {
    margin-top: 12px;
    padding-top: 12px;
    border-top: 1px solid var(--separator);
    display: flex;
    flex-direction: column;
    gap: 12px;
    max-width: 640px;
  }
  .checkbox-row.disabled {
    opacity: var(--disabled-opacity);
  }
  .task-amounts { display: flex; flex-wrap: wrap; gap: 12px; }
  .task-amounts label { display: grid; gap: 4px; font-size: var(--fs-s); }
  .window-row {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-m);
  }
  .editor-section {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .editor-head {
    display: flex;
    justify-content: space-between;
    align-items: center;
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text-dim);
  }
  .editor-line {
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .editor-line select {
    flex: 1;
    min-width: 0;
  }
  .usd {
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .num-in {
    width: 96px;
    text-align: end;
    font-variant-numeric: tabular-nums;
  }
  .rm-btn:hover {
    color: var(--danger);
    background: var(--danger-soft);
  }
  .editor-actions .dim { flex-basis: 100%; }
  .editor-actions {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 12px;
    flex-wrap: wrap;
  }
  .dim {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-s);
  }
  #budget-validation { color: var(--danger); }
</style>
