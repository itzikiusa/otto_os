<script lang="ts">
  import { onMount } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { providerReadiness } from '../../lib/providers';
  import { inferProviderFamily, runtimeBaselineCaps } from '../../lib/providerRegistry';
  import { limits } from '../../lib/stores/usageLimits.svelte';
  import { pickerEfforts, modelsForProvider, supportsModelSelection, type EffortLevel } from '../../lib/providerModels';
  import { presetCapacity, decodePresets, presetKey, projectPreset, type LaunchPreset } from './sessionPresets';

  let { accountIds, user, workspace, kind, provider, model, effort, providers, disabled, apply, supervised = $bindable(), browser = $bindable(), browserProviders }: {
    accountIds: Record<string, string>;
    user: string;
    workspace: string;
    kind: 'chat' | 'terminal';
    provider: string;
    model: string;
    effort: EffortLevel | null;
    providers: string[];
    disabled: boolean;
    supervised: boolean;
    browser: boolean;
    browserProviders: string[];
    apply: (preset: LaunchPreset) => void;
  } = $props();
  const key = $derived(presetKey(user, workspace, kind));
  let version = $state(0);
  let selection = $state('');
  let field: HTMLDivElement;
  // Keep the comparison with its trigger above the fixed launch footer.
  // Only a new selection may scroll, never a late allowance update.
  $effect(() => {
    if (!selection) return;
    const body = field.closest('.sheet-body');
    if (!body) return;
    const box = field.getBoundingClientRect();
    const viewport = body.getBoundingClientRect();
    if (box.bottom > viewport.bottom || box.top < viewport.top) {
      field.scrollIntoView({ block: box.height >= viewport.height ? 'start' : 'nearest' });
    }
  });
  let notice = $state('');
  const presets = $derived.by(() => {
    void version;
    try { return decodePresets(localStorage.getItem(key)); } catch { return null; }
  });
  const choice = $derived(presets?.find(p => p.name === selection));
  const browserCapable = (p: string) => kind === 'terminal' && browserProviders.includes(inferProviderFamily(p, auth.meta));
  type Configuration = Omit<LaunchPreset, 'name'>;
  const current: Configuration = $derived({
    provider, model, effort: kind === 'chat' ? effort : null,
    restriction: kind === 'chat' && supervised ? 'supervised' : browserCapable(provider) && !browser ? 'browser-off' : undefined,
  });
  function unavailable(p: LaunchPreset): string {
    if (!providers.includes(p.provider) || !providerReadiness(p.provider).available) return 'Provider unavailable in this mode.';
    if (p.restriction && (p.restriction === 'supervised') !== (kind === 'chat')) return 'This restriction belongs to a different mode.';
    if (p.model && kind === 'terminal' && !supportsModelSelection(p.provider, auth.meta)) return 'This provider does not support choosing a model.';
    if (p.model && !modelsForProvider(p.provider, auth.meta).some(m => m.id === p.model)) return 'Model missing from the current catalog.';
    if (p.effort && (kind !== 'chat' || !pickerEfforts(p.provider, p.model, auth.meta, runtimeBaselineCaps(p.provider, auth.meta)?.efforts ?? []).includes(p.effort))) return 'Effort unavailable for this provider.';
    return '';
  }
  const showLimits = $derived(!!choice && [provider, choice.provider].some(p => p === 'codex' || p === 'claude') && auth.can('usage', 'view'));
  $effect(() => {
    if (showLimits) return limits.mount();
  });
  const reason = $derived(choice ? unavailable(choice) : '');
  const summary = (p: Configuration) => [p.provider, p.provider === 'shell' ? '' : p.model || 'Default model', p.effort,
    p.restriction === 'supervised' ? 'Asks before acting' : p.restriction === 'browser-off' ? 'Browser tools off' : ''].filter(Boolean).join(' · ');
  function preview(p: Configuration) {
    const description = p.model ? modelsForProvider(p.provider, auth.meta).find(m => m.id === p.model)?.description : null;
    const canShow = showLimits && (p.provider === 'claude' || p.provider === 'codex');
    const left = canShow && !limits.error ? presetCapacity(limits.data, p.provider, accountIds[p.provider], limits.now) : null;
    const permission = kind === 'chat' ? (p.restriction === 'supervised' || supervised ? 'Asks before acting' : 'Inherit server permissions')
      : browserCapable(p.provider) ? (p.restriction === 'browser-off' || !browser ? 'Browser tools off' : 'Browser tools on')
      : 'No browser tools';
    const login = p.provider === 'codex' || p.provider === 'claude' ? (accountIds[p.provider] ? 'Selected account' : 'Default login') : '';
    return { ...p, description, permission, login, capacity: left || (canShow && limits.loading ? 'Checking allowance…' : 'Allowance unknown') };
  }
  const comparison = $derived(choice ? [preview(current), preview(choice)] : []);
  function applyChoice() {
    if (!choice || disabled || unavailable(choice)) return;
    if (choice.restriction === 'supervised') supervised = true;
    if (choice.restriction === 'browser-off') browser = false;
    apply(choice);
    notice = 'Preset applied. Review the session before starting.';
  }
  let active = false;
  onMount(() => {
    active = true;
    function refresh(e: StorageEvent) {
      if (e.key === null || e.key === key) { selection = ''; notice = ''; version++; }
    }
    window.addEventListener('storage', refresh);
    return () => { active = false; window.removeEventListener('storage', refresh); };
  });
  async function edit(action: 'save' | 'rename' | 'replace' | 'remove') {
    if (!active || !presets || disabled) return;
    const before = presets;
    const target = key;
    const selected = choice;
    const snapshot = current;
    let next: LaunchPreset[], name: string;
    if (action === 'save' || action === 'rename') {
      const original = action === 'rename' ? selected : undefined;
      if (action === 'rename' && !original) return;
      const entered = await confirmer.promptText(summary(original ?? snapshot), {
        title: original ? 'Rename session preset' : 'Save session preset', confirmLabel: original ? 'Rename' : 'Save',
        initial: original?.name, placeholder: 'Preset name',
        validate: value => value.length > 80 ? 'Use up to 80 characters.'
          : before.some(p => p !== original && p.name.toLowerCase() === value.trim().toLowerCase()) ? 'This name is already in use.' : null,
      });
      if (!entered) return;
      const preset = projectPreset({ ...(original ?? snapshot), name: entered });
      if (!preset) { notice = 'Check the name and model before saving.'; return; }
      name = preset.name;
      next = original ? before.map(p => p === original ? preset : p) : [...before, preset];
    } else {
      if (!selected) return;
      const remove = action === 'remove';
      if (!await confirmer.ask(remove ? 'Remove this preset from this device?' : summary(snapshot),
        { title: (remove ? 'Remove ' : 'Update ') + selected.name, confirmLabel: remove ? 'Remove' : 'Update', danger: remove })) return;
      name = remove ? '' : selected.name;
      next = remove ? before.filter(p => p !== selected) : before.map(p => p === selected ? { ...snapshot, name } : p);
    }
    if (!active || target !== key || disabled) return;
    try {
      const latest = decodePresets(localStorage.getItem(target));
      if (JSON.stringify(latest) !== JSON.stringify(before)) {
        version++; selection = ''; notice = 'Presets changed in another window. Review the updated list.'; return;
      }
      const raw = JSON.stringify(next);
      if (!decodePresets(raw)) { notice = 'Check the model and effort before saving.'; return; }
      localStorage.setItem(target, raw);
      version++;
      selection = name;
      notice = action === 'remove' ? 'Preset removed.' : action === 'rename' ? 'Preset renamed.' : 'Preset saved.';
    } catch { notice = 'Couldn’t save this preset on this device.'; }
  }
</script>

<div class="field" bind:this={field}>
  <label for="ns-preset">Session preset</label>
  <div class="choices">
    <select class="input" id="ns-preset" bind:value={selection} onchange={() => (notice = '')} disabled={disabled || !presets?.length}>
      <option value="">Choose a preset…</option>
      {#each presets ?? [] as p (p.name)}<option value={p.name}>{p.name}</option>{/each}
    </select>
    {#if choice}
      <button type="button" class="btn small" disabled={disabled || !!reason}
        onclick={applyChoice}>Apply preset</button>
      <button type="button" class="icon-btn" title="Preset actions" aria-label="Preset actions" aria-haspopup="menu"
        {disabled} onclick={(e) => ctxMenu.showAt(e.currentTarget, [
          { label: 'Save as preset…', disabled: !provider, action: () => void edit('save') },
          { label: 'Rename preset…', action: () => void edit('rename') },
          { label: 'Update preset', action: () => void edit('replace') },
          { label: 'Remove preset…', danger: true, action: () => void edit('remove') },
        ], { align: 'end' })}><Icon name="more" size={16} /></button>
    {:else}
      <button type="button" class="btn small" disabled={disabled || !presets || !provider} onclick={() => void edit('save')}>Save as preset…</button>
    {/if}
  </div>
  <span class="hint" role="status">{presets === null ? 'Saved presets are unavailable on this device.' : notice}</span>
  {#if kind === 'chat'}
    <label class="supervision"><input type="checkbox" bind:checked={supervised} {disabled} /> Request supervised access</label>
  {/if}
  {#if choice}
    {#if reason}<span class="hint warning">{reason}</span>{/if}
    <div class="comparison" role="group" aria-label="Preset preview" aria-live="polite">
      {#each comparison as item, i}
        <div>
          <strong>{i ? reason ? 'Unavailable preset' : 'With preset' : 'Current'}</strong>
          <bdi>{item.provider}{item.provider === 'shell' ? '' : ' · ' + (item.model || 'Default model')}{item.effort ? ' · ' + item.effort : ''}</bdi>
          <span>{item.permission}</span>
          {#if item.login}<span>{item.login}</span>{/if}
          {#if item.provider !== 'shell'}
            <span>{item.capacity}</span>
            <span>Cost unknown</span>
            {#if item.description}<span>Model catalog · {item.description}</span>{/if}
          {/if}
        </div>
      {/each}
    </div>
    {#if provider !== 'shell' && choice.provider !== 'shell'}
      <span class="hint">{inferProviderFamily(provider, auth.meta) === inferProviderFamily(choice.provider, auth.meta)
        ? 'Same provider family.' : 'Different provider family for a second opinion.'} Speed and quality are not measured.</span>
    {/if}
  {/if}
  <span class="hint">Saves the provider, model, supported effort and any access restriction on this device. Each provider keeps its current account. {kind === 'terminal' ? 'Folders, network, MCP profiles and permission prompts stay as set.' : 'An existing supervised choice stays on.'}</span>
</div>

<style>
  .choices { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); }
  .choices select { flex: 1 1 160px; min-inline-size: 0; max-inline-size: 100%; }
  .supervision { display: flex; align-items: center; gap: var(--sp-2); }
  .comparison { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--sp-3); padding: var(--sp-2); background: var(--bg); border-radius: var(--radius-s); }
  .comparison > div { display: grid; align-content: start; gap: var(--sp-1); font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere; }
  .comparison > div + div { border-inline-start: 1px solid var(--separator); padding-inline-start: var(--sp-2); }
  .comparison strong, .comparison bdi { color: var(--text); }
  .hint { overflow-wrap: anywhere; }
  .hint.warning { color: var(--warning); }
  .hint:empty { display: none; }
</style>
