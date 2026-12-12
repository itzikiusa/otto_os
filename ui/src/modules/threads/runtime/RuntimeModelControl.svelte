<script lang="ts">
  // The composer's model chip ("Opus 5.5 · Medium" with the provider glyph)
  // and the model / effort picker it opens (lazy). Below the thread's own
  // provider the picker lists the others ("Continue with another provider"):
  // a model picked there arms a switch for the next message (providerSwitch.ts).
  import { untrack } from 'svelte';
  import { runtimeDrafts } from '../../../lib/stores/runtimeDrafts.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { whenIdle } from '../../../lib/lazy-component.svelte';
  import { formatEffortShort, formatModelLabel, normalizeEffort } from '../../../lib/providerModels';
  import { agentProviders, harnessLabel, isRuntimeProvider, orderThreadHarnesses, providerReadiness } from '../../../lib/providers';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { providerAccounts } from '../../../lib/stores/providerAccounts.svelte';
  import type { RuntimeSession } from '../../../lib/api/types';
  import type { ParsedSlashIntent } from '../../../lib/slashActions';
  import { runtimeBaselineCaps } from '../../../lib/providerRegistry';
  import { modelCommand } from './modelCommand';
  import { resolveEffectiveDraftModel } from './runtimeComposer';
  import { armSwitch, switchTargets } from './providerSwitch';
  import { runtimeViews } from './runtimeView.svelte';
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
  const armed = $derived(draft.provider && draft.provider !== provider ? draft.provider : null);
  const shown = $derived(armed ?? provider);
  const chosen = $derived(armed ? (draft.model ?? null) : resolveEffectiveDraftModel(draft.model, session?.model));
  const targets = $derived(
    switchTargets(provider, orderThreadHarnesses(agentProviders()), (p) => isRuntimeProvider(p, auth.meta) && providerReadiness(p).available),
  );
  // The named account the thread signs in with (none on the default login).
  const account = $derived(session?.meta?.account_id && !armed ? providerAccounts().find((a) => a.id === session.meta?.account_id)?.label ?? 'Named account' : armed === 'codex' || armed === 'claude' ? 'Default login' : undefined);
  const effort = $derived(normalizeEffort(draft.effort ?? (armed ? null : session?.effort)));
  const label = $derived.by(() => {
    const name = chosen ? formatModelLabel(shown, chosen, auth.meta) : harnessLabel(shown);
    return [name, effort ? formatEffortShort(effort) : levels?.length ? 'Default effort' : '', account].filter(Boolean).join(' · ');
  });
  // The context meter waits for the thread's first paint (whenIdle).
  let meterIdle = $state(false);
  $effect(() => whenIdle(() => (meterIdle = true), 300));
  function pickProvider(p: string): void {
    armSwitch(draft, provider, p);
  }
  const levels = $derived(armed ? runtimeBaselineCaps(shown, auth.meta)?.efforts : efforts);
  const profile = $derived(armed ? undefined : session?.meta?.account_id);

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
        if (intent.kind === 'set-effort' || previous !== pick.effort) draft.effort = pick.effort ?? (armed ? null : '');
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
  provider={shown}
  {label}
  expanded={open}
  {disabled}
  showIcon={!!session}
  {testId}
  onprefetch={() => ModelPicker.prefetch()}
  onopen={showPicker}
/>
{#if open && el && ModelPicker.component}
  <ModelPicker.component
    anchor={el}
    providers={targets}
    provider={shown}
    home={provider}
    accountId={profile}
    model={chosen}
    {effort}
    mode="full"
    onprovider={pickProvider}
    onmodel={(m) => { draft.model = m; if (armed) open = false; }}
    oneffort={efforts.length || armed ? (e) => (draft.effort = e ?? (armed ? null : '')) : undefined}
    effortLevels={levels}
    onclose={() => (open = false)}
  />
{/if}
