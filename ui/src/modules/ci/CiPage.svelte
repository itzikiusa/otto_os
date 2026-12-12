<script lang="ts">
  // CI page shell (docs/features/ci.md). Providers share one connection
  // switcher. Each console and dialog loads as a separate chunk.
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { recallSelection, rememberSelection } from '../../lib/lastSelection';
  import { winKey } from '../../lib/win';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { chooseProvider, ciProviders, listConnections, pickEntry, type CiEntry, type CiProvider } from './providers';

  const consoles = new Map(ciProviders.map((p) => [p.id, lazyComponent(p.console)]));
  const dialogs = new Map(ciProviders.map((p) => [p.id, lazyComponent(p.dialog)]));
  // Empty state and transient fallback badge stay off the initial `page:ci` bundle (A05).
  const EmptyState = lazyComponent(() => import('../../lib/components/EmptyState.svelte'));
  const EnvBadge = lazyComponent(() => import('../../lib/components/EnvBadge.svelte'));

  // Raw: replaced whole on every load, and a proxy would break the provider identity.
  let entries = $state.raw<CiEntry[]>([]);
  let loading = $state(true);
  let error = $state('');
  // 0.7.1-rc.1 remembered the Jenkins page's controller under its own key.
  // Per window (the main window keeps the 0.7 key).
  const initialSelectedId = recallSelection(winKey('ci.connection')) ?? recallSelection('ci.connection') ?? recallSelection('jenkins.controller');
  let selectedId = $state(initialSelectedId);
  let dialog = $state<{ provider: CiProvider; adding: boolean } | null>(null);
  const canAdmin = $derived(auth.can('ci', 'admin'));
  const sel = $derived(pickEntry(entries, selectedId));
  const Console = $derived(sel ? consoles.get(sel.provider.id) : undefined);
  const Dialog = $derived(dialog ? dialogs.get(dialog.provider.id) : undefined);
  const mine = (p: CiProvider) => entries.filter((e) => e.provider.id === p.id).map((e) => e.connection);

  // Prefetch the remembered provider console chunk in parallel with controller
  // resolution so first paint does not serialize list -> chunk -> console (A05).
  const rememberedProvider = recallSelection('ci.provider');
  if (rememberedProvider) {
    consoles.get(rememberedProvider)?.prefetch();
  }

  // A retry must not switch the build under the reader or let an earlier
  // dialog refresh overwrite a later save.
  let request = 0;
  async function load(): Promise<void> {
    const mine = ++request;
    loading = true;
    try {
      const next = await listConnections();
      if (mine !== request) return;
      selectedId = sel?.connection.id ?? selectedId;
      entries = next.entries;
      error = next.error;
      if (sel) rememberSelection('ci.provider', sel.provider.id);
    } catch (e) {
      if (mine === request) error = loadErrorText(e);
    } finally {
      if (mine === request) loading = false;
    }
  }
  void load();

  function select(id: string): void {
    selectedId = id;
    rememberSelection(winKey('ci.connection'), id);
    const hit = entries.find((e) => e.connection.id === id);
    if (hit) rememberSelection('ci.provider', hit.provider.id);
  }

  // Add connection asks which provider first, then opens its form.
  async function add(): Promise<void> {
    const provider = await chooseProvider();
    if (provider) dialog = { provider, adding: true };
  }

  // A request to show one connection ("Open in Argo CD" from a Jenkins build,
  // argocd/argoOpen.svelte.ts): its console then takes the request. An event,
  // not an import, so the page chunk stays small.
  $effect(() => {
    const on = (e: Event) => select((e as CustomEvent<string>).detail);
    window.addEventListener('otto:ci-select', on);
    return () => window.removeEventListener('otto:ci-select', on);
  });
  const manage = () => (dialog = { provider: sel?.provider ?? ciProviders[0], adding: false });

  // Every connection of every provider (+ Add connection… for an admin): the
  // header's switcher, and on a phone each console's ⋯ "Connection" submenu.
  function switchItems(): MenuItem[] {
    const items: MenuItem[] = entries.map(({ provider, connection: c }) => ({
      label: c.environment === 'prod' ? `${c.name} · prod` : c.name,
      checked: c.id === sel?.connection.id,
      hint: provider.label,
      action: () => select(c.id),
    }));
    if (canAdmin) items.push({ separator: true }, { label: 'Add connection…', icon: 'plus', action: () => void add() });
    return items;
  }
  const pick = (e: MouseEvent): void => ctxMenu.show(e, switchItems());

  const more = () => [{ label: 'Connections…', icon: 'pipeline' as const, action: manage }];
</script>

<div class="ci-page" data-testid="jenkins-page">
  {#if sel && Console?.component}
    <Console.component connections={mine(sel.provider)} selected={sel.connection.id} onselect={select} onmanage={manage} {switchItems}>
      {#snippet connectionNotice()}
        {#if error}<LoadState variant="compact" what="some CI connections" {loading} {error} empty onretry={load} />{/if}
      {/snippet}
      {#snippet switcher()}
        <!-- An admin always gets the menu: its "Add connection…" is the one way to add the other provider's kind. -->
        {#if entries.length > 1 || canAdmin}
          <button
            type="button"
            class="btn small ghost ci-pick"
            aria-haspopup="menu"
            aria-label="Connection: {sel.connection.name} ({sel.provider.label})"
            title="Switch connection"
            onclick={pick}
            data-testid="jk-controller"
          >
            <span class="ci-name" dir="auto">{sel.connection.name}</span><Icon name="chevronDown" size={12} />
          </button>
        {:else}
          <span class="ci-name dim" dir="auto" title={sel.provider.label} data-testid="jk-controller-name">{sel.connection.name}</span>
        {/if}
      {/snippet}
    </Console.component>
  {:else}
    <PageHeader title="CI/CD" icon="pipeline" more={entries.length > 0 ? more : undefined}>
      {#snippet badge()}
        {#if sel && EnvBadge.component}<EnvBadge.component env={sel.connection.environment} />{/if}
      {/snippet}
    </PageHeader>
    {#if !sel && (loading || error)}
      <LoadState variant="page" what="CI connections" {loading} {error} empty onretry={load} />
    {:else if !sel}
      {#if EmptyState.component}
        <EmptyState.component
          variant="page"
          icon="pipeline"
          title="No CI connection yet"
          body={canAdmin ? 'Connect a CI server to see its jobs, builds and logs here. Otto supports Jenkins, Argo CD and GitHub Actions.' : 'Ask an admin to connect a CI server.'}
          actionLabel={canAdmin ? 'Add connection' : undefined}
          onaction={canAdmin ? () => void add() : undefined}
        />
      {:else}
        <LoadState variant="page" what="CI/CD" empty loading={!EmptyState.error} error={EmptyState.error ?? ''} onretry={EmptyState.retry} />
      {/if}
    {:else}
      <LoadState variant="page" what="the {sel.provider.label} console" empty loading={!Console?.error} error={Console?.error ?? ''} onretry={Console?.retry} />
    {/if}
  {/if}
</div>

{#if dialog && Dialog?.component}
  <Dialog.component connections={mine(dialog.provider)} startAdding={dialog.adding} onchange={() => void load()} onclose={() => (dialog = null)} />
{/if}

<style>
  .ci-page {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .ci-pick {
    max-width: 240px;
  }
  .ci-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ci-name.dim {
    color: var(--text-dim);
  }
</style>
