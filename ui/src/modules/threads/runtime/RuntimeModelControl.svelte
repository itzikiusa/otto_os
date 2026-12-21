<script lang="ts">
  // The composer's model chip ("Opus 5.5 · Medium" with the provider glyph),
  // its sibling account chip ("Default login" / named login / grouped custom
  // provider), and the model / effort picker (lazy). Below the thread's own
  // provider the picker lists the others ("Continue with another provider"):
  // picking a model or account arms a switch for the next message (providerSwitch.ts).
  import { untrack } from 'svelte';
  import { runtimeDrafts } from '../../../lib/stores/runtimeDrafts.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { whenIdle } from '../../../lib/lazy-component.svelte';
  import { formatEffortShort, formatModelLabel, normalizeEffort } from '../../../lib/providerModels';
  import { agentProviders, displayProvider, harnessLabel, isRuntimeProvider, orderThreadHarnesses, providerReadiness, topLevelProviders } from '../../../lib/providers';
  import { auth } from '../../../lib/stores/auth.svelte';
  import type { RuntimeSession } from '../../../lib/api/types';
  import type { ParsedSlashIntent } from '../../../lib/slashActions';
  import { runtimeBaselineCaps } from '../../../lib/providerRegistry';
  import { modelCommand } from './modelCommand';
  import { resolveEffectiveDraftModel } from './runtimeComposer';
  import { armSwitch, hasArmedSwitch, switchTargets } from './providerSwitch';
  import { runtimeViews } from './runtimeView.svelte';
  import RuntimeAccountChip from './RuntimeAccountChip.svelte';
  import RuntimeModelChip from './RuntimeModelChip.svelte';

  const ModelPicker = lazyComponent(() => import('../../../lib/components/ModelPickerPopover.svelte'));
  // Loaded once the provider has reported a context window (most turns start without one).
  const ContextMeter = lazyComponent(() => import('./RuntimeContextMeter.svelte'));

  interface Props {
    provider: string;
    session: RuntimeSession | null | undefined;
    ownerId: string;
    efforts: string[];
    disabled: boolean;
    testId: string;
    /** The context meter's "Compact the conversation": type the agent's command. */
    oncompact?: (command: string) => void;
  }
  let { provider, session, ownerId, efforts, disabled, testId, oncompact }: Props = $props();
  const draft = untrack(() => runtimeDrafts.for(ownerId));
  // How full the context is, beside the chip (RuntimeContextMeter).
  const view = $derived(session ? runtimeViews.projections[session.id] : null);
  let open = $state(false);
  let el = $state<HTMLButtonElement | null>(null);
  const homeAccountId = $derived(typeof session?.meta?.account_id === 'string' ? session.meta.account_id : '');
  const armed = $derived(draft.provider && draft.provider !== provider ? draft.provider : null);
  const switched = $derived(hasArmedSwitch(draft, provider, homeAccountId));
  const shown = $derived(armed ?? provider);
  const shownParent = $derived(displayProvider(shown, auth.meta));
  const homeParent = $derived(displayProvider(provider, auth.meta));
  const effectiveAccountId = $derived(
    armed
      ? (draft.accountId ?? '')
      : draft.accountId !== null
        ? draft.accountId
        : homeAccountId,
  );
  const chosen = $derived(switched ? (draft.model ?? null) : resolveEffectiveDraftModel(draft.model, session?.model));
  const targets = $derived(
    switchTargets(
      homeParent,
      topLevelProviders(orderThreadHarnesses(agentProviders()), auth.meta),
      (p) => isRuntimeProvider(p, auth.meta) && providerReadiness(p).available,
    ),
  );
  const effort = $derived(normalizeEffort(draft.effort ?? (switched ? null : session?.effort)));
  const levels = $derived(switched ? runtimeBaselineCaps(shown, auth.meta)?.efforts : efforts);
  const label = $derived.by(() => {
    const name = chosen ? formatModelLabel(shown, chosen, auth.meta) : harnessLabel(shownParent);
    return [name, effort ? formatEffortShort(effort) : levels?.length ? 'Default effort' : ''].filter(Boolean).join(' · ');
  });
  // The context meter waits for the thread's first paint (whenIdle).
  let meterIdle = $state(false);
  $effect(() => whenIdle(() => (meterIdle = true), 300));

  function pickProvider(p: string): void {
    // Picking back the thread's own parent family restores its home provider/account.
    if (p === homeParent) armSwitch(draft, provider, provider, { homeAccountId, toAccountId: homeAccountId });
    else armSwitch(draft, provider, p, { homeAccountId, toAccountId: '' });
  }

  function pickAccount(accountId: string): void {
    armSwitch(draft, provider, shownParent, { homeAccountId, toAccountId: accountId });
  }

  function pickCustomAccount(slug: string): void {
    armSwitch(draft, provider, slug, { homeAccountId, toAccountId: '' });
  }

  const profile = $derived(effectiveAccountId || undefined);

  function showPicker(): void {
    if (ModelPicker.error) ModelPicker.retry();
    open = true;
  }

  export async function command(intent: ParsedSlashIntent): Promise<void> {
    if (disabled) return;
    if (intent.kind === 'set-model' || intent.kind === 'set-effort') {
      const text = draft.text, id = profile, target = shown, model = chosen, previous = effort;
      const pick = await modelCommand(intent, target, id, model, previous, levels);
      if (draft.text !== text || profile !== id || shown !== target || chosen !== model || effort !== previous) return;
      if (pick) {
        if (intent.kind === 'set-model') draft.model = pick.model;
        if (intent.kind === 'set-effort' || previous !== pick.effort) draft.effort = pick.effort ?? (switched ? null : '');
        draft.text = '';
        return;
      }
    }
    draft.text = '';
    showPicker();
  }
</script>

{#if meterIdle && view?.thread?.context_usage?.max_tokens && ContextMeter.component}<ContextMeter.component usage={view.thread.context_usage} compact={view.commands.some((c) => c.name === 'compact') ? 'compact' : null} {oncompact} />{/if}
<RuntimeModelChip
  bind:el
  provider={shownParent}
  {label}
  expanded={open}
  {disabled}
  showIcon={!!session}
  {testId}
  onprefetch={() => ModelPicker.prefetch()}
  onopen={showPicker}
/>
{#if session}
  <RuntimeAccountChip
    parent={shownParent}
    effectiveProvider={shown}
    {effectiveAccountId}
    workspaceId={session.workspace_id}
    {disabled}
    onpickAccount={pickAccount}
    onpickCustom={pickCustomAccount}
  />
{/if}
{#if open && el && ModelPicker.component}
  <ModelPicker.component
    anchor={el}
    providers={targets}
    provider={shownParent}
    home={homeParent}
    accountId={profile}
    model={chosen}
    {effort}
    mode="full"
    onprovider={pickProvider}
    onmodel={(m) => { draft.model = m; if (switched) open = false; }}
    oneffort={efforts.length || switched ? (e) => (draft.effort = e ?? (switched ? null : '')) : undefined}
    effortLevels={levels}
    onclose={() => (open = false)}
  />
{/if}
