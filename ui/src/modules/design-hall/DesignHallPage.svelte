<script lang="ts">
  // Design Hall — module entry (`#/design…`). Resolves the sub-route to a view
  // and owns the creation affordances every view shares: the "New ▾" menu
  // (global, viewport-clamped ctxMenu), the New design sheet, file import and
  // New project. Routes:
  //   #/design                lobby               #/design/a/<id>      one artifact
  //   #/design/p/<id>         a project           #/design/studio/<id> a studio
  //   #/design/story/<id>     designs for a story #/design/brand       Brand Kit
  //   #/design/learned[/<tab>] Team design rules (`#/design/spatial` → lobby)
  //   #/design/create[/…]     Create, the plain-words front door
  import { onDestroy, untrack } from 'svelte';
  import { router } from '../../lib/router.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { toastError } from '../../lib/toastError';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { canViewAudio } from '../../lib/design/audioAccess';
  import { registry } from '../../lib/commands.svelte';
  import { createProject } from '../../lib/api/design';
  import type { DesignStudio } from '../../lib/api/types';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import Lobby from './Lobby.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { parseDesignRoute, studioInfo } from './model';
  import { IMPORT_ACCEPT, importDesignFile } from './create';
  import { library } from './library.svelte';
  import { releaseModelCache } from './studio3d/sources';

  const TtsStudioPage = lazyComponent(() => import('./tts/TtsStudioPage.svelte'));
  const CreatePage = lazyComponent(() => import('./create/CreatePage.svelte'));
  // The lobby is the first paint; an artifact (export menu, CodeMirror), a
  // collection, the brand kit, the rules and the new-design sheet (exporters,
  // 3D viewport, game helpers) load when opened.
  const ArtifactViewLazy = lazyComponent(() => import('./ArtifactView.svelte'));
  const CollectionLazy = lazyComponent(() => import('./CollectionView.svelte'));
  const BrandKitLazy = lazyComponent(() => import('./BrandKitPage.svelte'));
  const LearnedLazy = lazyComponent(() => import('./LearnedPage.svelte'));
  const NewDesignLazy = lazyComponent(() => import('./NewDesignModal.svelte'));
  const isPageActive = usePageActive();
  // Keep the last `#/design/...` route while hidden in the keep-alive pool so
  // switching away to another module never unmounts an open studio or canvas.
  let designParts = $state.raw<string[]>(untrack(() => (router.parts[0] === 'design' ? router.parts : ['design'])));
  $effect.pre(() => {
    if (router.parts[0] === 'design') designParts = router.parts;
  });
  // A project was created, renamed or deleted in another window or by an agent.
  useResourceSync({ kinds: ['design_project'], active: isPageActive, refetch: () => library.refreshSoon(0) });
  const route = $derived(parseDesignRoute(designParts));
  const inCreate = $derived(designParts[1] === 'create');
  // Leaving the Design Hall: hand back the cached 3D model blobs (each pins
  // its bytes until revoked; the ones a live scene still holds go on release).
  onDestroy(releaseModelCache);
  const canView = $derived(auth.can('design', 'view'));
  const canEdit = $derived(auth.can('design', 'edit'));

  // ── New design sheet ──────────────────────────────────────────────────────
  interface NewInit {
    studio?: DesignStudio;
    format?: string;
    templateId?: string;
    projectId?: string | null;
    storyId?: string | null;
  }
  let newInit = $state.raw<NewInit | null>(null);
  function openNew(init: NewInit = {}): void {
    if (!canEdit) {
      toasts.warn('You can view designs but not create them', 'Ask a workspace admin for Design Hall edit access.');
      return;
    }
    newInit = init;
  }
  function created(id: string): void {
    newInit = null;
    void library.load();
    router.go(`design/a/${encodeURIComponent(id)}`);
  }

  /** Header "New ▾": one row per studio (the sheet then offers the studio's
   *  formats — Whiteboard: Mermaid, D2 or Excalidraw), import, new project. */
  function newMenu(e: MouseEvent): void {
    const s = (id: DesignStudio, label: string): MenuItem => ({
      label,
      icon: studioInfo(id).icon,
      disabled: !canEdit,
      action: () => openNew({ studio: id }),
    });
    ctxMenu.show(e, [
      s('frames', 'Frame screen'),
      s('graphics', 'Graphic'),
      s('site', 'Site'),
      s('3d', '3D scene'),
      s('whiteboard', 'Whiteboard diagram or board'),
      s('brand', 'Brand kit'),
      ...(canViewAudio() ? [{ label: 'Voice / TTS Studio', icon: 'volume' as const, action: () => router.go('design/tts') }] : []),
      { separator: true },
      { label: 'Import file…', icon: 'download', disabled: !canEdit, action: pickFile },
      { label: 'New project…', icon: 'folder', disabled: !canEdit, action: () => void newProject() },
    ]);
  }

  // ── Import ────────────────────────────────────────────────────────────────
  let fileInput = $state<HTMLInputElement | null>(null);
  /** One import at a time: the base64 read + upload can take a while. */
  let importing = $state(false);
  function pickFile(): void {
    if (importing) {
      toasts.info('Already importing', 'Wait for the current file to finish.');
      return;
    }
    fileInput?.click();
  }
  async function onFile(e: Event): Promise<void> {
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;
    const wsId = ws.currentId;
    if (!wsId) {
      toasts.warn('Pick a workspace first', 'Imported designs are filed under a workspace.');
      return;
    }
    const projectId = route.view === 'project' ? route.id : null;
    importing = true;
    const pending = toasts.info('Importing…', file.name);
    try {
      const id = await importDesignFile(file, { workspaceId: wsId, projectId });
      toasts.dismiss(pending);
      toasts.success('Imported', file.name);
      created(id);
    } catch (err) {
      toasts.dismiss(pending);
      toastError('Couldn’t import the file', err);
    } finally {
      importing = false;
    }
  }

  async function newProject(): Promise<void> {
    const wsId = ws.currentId;
    if (!wsId) {
      toasts.warn('Pick a workspace first', 'Projects are filed under a workspace.');
      return;
    }
    const name = await confirmer.promptText('A project groups the designs for one launch or epic.', {
      title: 'New project',
      confirmLabel: 'Create project',
      placeholder: 'Loyalty relaunch',
    });
    if (!name) return;
    try {
      const p = await createProject({ workspace_id: wsId, name });
      void library.load();
      router.go(`design/p/${encodeURIComponent(p.id)}`);
    } catch (e) {
      toastError('Couldn’t create the project', e);
    }
  }

  // ── ⌘K verbs for the module ──────────────────────────────────────────────
  $effect(() => {
    if (!isPageActive()) return;
    if (!canView) return registry.register('design-hall', []);
    return registry.register('design-hall', [
      { id: 'design.new', title: 'New design…', group: 'Design Hall', keywords: 'create frame graphic 3d whiteboard mockup', run: () => openNew({}) },
      { id: 'design.new-project', title: 'New design project…', group: 'Design Hall', keywords: 'create project epic', run: () => void newProject() },
      { id: 'design.import', title: 'Import design file…', group: 'Design Hall', keywords: 'upload png svg glb html excalidraw', run: pickFile },
      { id: 'design.brand', title: 'Go to Brand Kit', group: 'Design Hall', keywords: 'tokens colors palette typography', run: () => router.go('design/brand') },
      ...(canViewAudio() ? [{ id: 'design.tts', title: 'Go to Voice Studio (TTS)', group: 'Design Hall', keywords: 'tts speech voice dialogue audio narration game', run: () => router.go('design/tts') }] : []),
      { id: 'design.learned', title: 'Go to team design rules', group: 'Design Hall', keywords: 'what otto learned signals rules memory learning', run: () => router.go('design/learned') },
    ]);
  });
</script>

<div class="design-hall">
  {#if !canView}
    <PageHeader title="Design Hall" />
    <EmptyState
      variant="page"
      icon="designHall"
      title="You don’t have access to Design Hall"
      body="Ask a workspace admin to grant the Design Hall feature (Settings → Users)."
    />
  {:else if inCreate}
    <LazyMount lazy={CreatePage} what="Create" />
  {:else if route.view === 'lobby'}
    <Lobby onnew={newMenu} onimport={pickFile} onnewproject={() => void newProject()} />
  {:else if route.view === 'artifact'}
    {@const artifactId = route.id.split('?')[0]}
    {#key artifactId}
      <LazyMount lazy={ArtifactViewLazy} what="the design" props={{ id: artifactId }} />
    {/key}
  {:else if route.view === 'project'}
    <LazyMount lazy={CollectionLazy} what="the project" props={{ scope: { kind: 'project', id: route.id }, onnew: openNew }} />
  {:else if route.view === 'studio'}
    <LazyMount lazy={CollectionLazy} what="the studio" props={{ scope: { kind: 'studio', id: route.id }, onnew: openNew }} />
  {:else if route.view === 'story'}
    <LazyMount lazy={CollectionLazy} what="the story’s designs" props={{ scope: { kind: 'story', id: route.id }, onnew: openNew }} />
  {:else if route.view === 'brand'}
    <LazyMount lazy={BrandKitLazy} what="the brand kit" />
  {:else if route.view === 'tts' && !canViewAudio()}
    <PageHeader title="Voice Studio" />
    <PageBody>
      <EmptyState
        variant="page"
        icon="lock"
        title="Voice Studio needs Product view access"
        body="Ask an admin for permission to browse voices and saved clips. The Product page can stay turned off."
        actionLabel="Browse designs"
        onaction={() => router.go('design')}
      />
    </PageBody>
  {:else if route.view === 'tts'}
    {#key JSON.stringify([auth.realUser?.id, auth.me?.id, ws.currentId])}
      <LazyMount lazy={TtsStudioPage} what="Voice Studio" />
    {/key}
  {:else if route.view === 'learned'}
    <LazyMount lazy={LearnedLazy} what="the team rules" props={{ tab: route.tab }} />
  {/if}
</div>

<input
  bind:this={fileInput}
  class="file"
  type="file"
  accept={IMPORT_ACCEPT}
  onchange={onFile}
  tabindex="-1"
  aria-hidden="true"
  data-testid="design-import-input"
/>

{#if newInit}
  <LazyMount
    lazy={NewDesignLazy}
    what="the new design sheet"
    quiet
    onerror={() => (newInit = null)}
    props={{ ...newInit, onclose: () => (newInit = null), oncreated: created }}
  />
{/if}

<style>
  .design-hall {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .file {
    display: none;
  }
</style>
