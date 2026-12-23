<script module lang="ts">
  import { listConnections } from './providers';
  type CiData = Awaited<ReturnType<typeof listConnections>>;
  let cache: { d: CiData; t: number } | null = null;
</script>

<script lang="ts">
  // CI page shell (docs/features/ci.md). Providers share one connection
  // switcher. Each console and dialog loads as a separate chunk.
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { recallSelection, rememberSelection } from '../../lib/lastSelection';
  import { winKey } from '../../lib/win';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { chooseProvider, ciProviders, pickEntry, type CiDialog, type CiProvider } from './providers';

  const consoles = new Map(ciProviders.map((p) => [p.id, lazyComponent(p.console)]));
  const Dialog = lazyComponent(() => import('./CiConnections.svelte'));
  // Empty state and transient fallback badge stay off the initial `page:ci` bundle (A05).
  const EmptyState = lazyComponent(() => import('./CiEmpty.svelte'));
  const EnvBadge = lazyComponent(() => import('../../lib/components/EnvBadge.svelte'));

  // Raw: replaced whole on every load, and a proxy would break the provider identity.
  const warm = cache && Date.now() - cache.t < 30_000 ? cache.d : undefined;
  let data = $state.raw<CiData | undefined>(warm);
  const entries = $derived(data?.entries ?? []);
  let loading = $state(!warm);
  let error = $state(warm?.error ?? '');
  // 0.7.1-rc.1 remembered the Jenkins page's controller under its own key.
  // Per window (the main window keeps the 0.7 key).
  const initialSelectedId = recallSelection(winKey('ci.connection')) ?? recallSelection('ci.connection') ?? recallSelection('jenkins.controller');
  let selectedId = $state(initialSelectedId);
  let dialog = $state.raw<CiDialog | null>(null);
  const canAdmin = $derived(auth.can('ci', 'admin'));
  const sel = $derived(pickEntry(entries, selectedId));
  const Console = $derived(sel ? consoles.get(sel.provider.id) : undefined);
  const menu = $derived(data?.menu(entries, sel, select, request => (dialog = request), add));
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
  async function load(force = false): Promise<void> {
    if (!force && cache && !cache.d.error && Date.now() - cache.t < 30_000) {
      data = cache.d; error = ''; loading = false; return;
    }
    const mine = ++request;
    loading = true;
    try {
      const next = await listConnections();
      if (mine !== request) return;
      selectedId = sel?.connection.id ?? selectedId;
      data = next; error = next.error; cache = { d: next, t: Date.now() };
      if (sel) rememberSelection('ci.provider', sel.provider.id);
    } catch (e) {
      if (mine === request) error = loadErrorText(e);
    } finally {
      if (mine === request) loading = false;
    }
  }
  void load();

  // A connection added, edited or deleted on another client (ws.md §
  // `resource_changed`) re-reads the list past the 30 s cache; the open one
  // gone returns to the first remaining connection with a calm notice.
  let gone = $state(false);
  useResourceSync({
    kinds: ['jenkins_controller', 'argocd_connection', 'gha_connection'],
    refetch: () => load(true),
    openId: () => sel?.connection.id,
    has: (id) => entries.some((e) => e.connection.id === id),
    onOpenDeleted: () => { gone = true; selectedId = null; },
  });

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
  const manage = () => (dialog = { provider: sel?.provider ?? ciProviders[0] });
  const pick = (e: MouseEvent): void => ctxMenu.show(e, menu?.items() ?? []);
  const more = () => [
    ...(menu?.editable.length ? [menu.edit] : []),
    { label: 'Connections…', icon: 'pipeline' as const, action: manage },
  ];
</script>

<div class="ci-page" data-testid="jenkins-page">
  {#if sel && Console?.component}
    <Console.component connections={mine(sel.provider)} selected={sel.connection.id} onselect={select} onmanage={manage} onedit={menu?.editCurrent} phoneItems={menu?.phoneItems}>
      {#snippet connectionNotice()}
        {@render goneNotice()}
        {#if error}<LoadState variant="compact" what="some CI connections" {loading} {error} empty onretry={() => load(true)} />{/if}
      {/snippet}
      {#snippet switcher()}
        <!-- An admin always gets the menu: its "Add connection…" is the one way to add the other provider's kind. -->
        {#if entries.length > 1 || canAdmin || menu?.editable.length}
          <button
            type="button"
            class="btn small ghost ci-pick"
            aria-haspopup="menu"
            aria-label="Connection: {sel.label} ({sel.provider.label})"
            title="Switch connection"
            onclick={pick}
            data-testid="jk-controller"
          >
            <span class="ci-name" dir="auto">{sel.label}</span><Icon name="chevronDown" size={12} />
          </button>
        {:else}
          <span class="ci-name dim" dir="auto" title={sel.provider.label} data-testid="jk-controller-name">{sel.label}</span>
        {/if}
      {/snippet}
    </Console.component>
  {:else}
    <PageHeader title="CI/CD" icon="pipeline" more={entries.length > 0 ? more : undefined}>
      {#snippet badge()}
        {#if sel && EnvBadge.component}<EnvBadge.component env={sel.connection.environment} />{/if}
      {/snippet}
    </PageHeader>
    {@render goneNotice()}
    {#if !sel && (loading || (error && !entries.length))}
      <LoadState variant="page" what="CI connections" {loading} {error} empty onretry={() => load(true)} />
    {:else if !sel}
      {#if EmptyState.component}
        <EmptyState.component available={entries.length} {canAdmin} {add} {pick} {error} retry={() => load(true)} />
      {:else}
        <LoadState variant="page" what="CI/CD" empty loading={!EmptyState.error} error={EmptyState.error ?? ''} onretry={EmptyState.retry} />
      {/if}
    {:else}
      <LoadState variant="page" what="the {sel.provider.label} console" empty loading={!Console?.error} error={Console?.error ?? ''} onretry={Console?.retry} />
    {/if}
  {/if}
</div>

{#snippet goneNotice()}
  {#if gone}<Notice title="Connection deleted" ondismiss={() => (gone = false)}>The connection you had open was deleted on another device.</Notice>{/if}
{/snippet}

{#if dialog && Dialog.component}
  <Dialog.component request={dialog} {entries} editable={menu?.editable ?? []} onchange={() => void load(true)} onclose={() => (dialog = null)} />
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
  @media (max-width: 640px), (pointer: coarse) {
    .ci-page :global(.ci-edit) { min-block-size: 44px; }
  }
</style>
