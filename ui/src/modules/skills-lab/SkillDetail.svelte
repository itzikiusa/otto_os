<script lang="ts" module>
  export type DetailTab = 'overview' | 'edit' | 'evals' | 'usage';
</script>

<script lang="ts">
  import { announce } from '../../lib/announce.svelte';
  // Skills Lab → Skills: the detail pane for one skill (grouped by name).
  //
  //   header   — name, description, category, the copies it has (Library ·
  //              Claude · Codex · Bundled) as a value picker, drift notes with
  //              "Compare with …", and the skill’s actions (Review, Evaluate,
  //              Install/Update, Copy to library, Delete in ⋯)
  //   Overview — SKILL.md frontmatter as a metadata card (description,
  //              triggers, allowed tools, version…) + its files, then the body
  //              rendered through the sanitized GFM renderer
  //   Edit     — the multi-file editor (SkillEditor)
  //   Evals / Usage — SkillActivity
  import { onDestroy, tick, untrack } from 'svelte';
  import { toastError } from '../../lib/toastError';
  import { checkSkillText } from './sha256';
  import { loadErrorText } from '../../lib/loadError';
  import { keepIfSame } from '../../lib/quietRead';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import type { SkillFileEntry } from '../../lib/api/types';
  import { skillLabApi } from '../../lib/api/skillLab';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { renderMarkdownGfm } from '../../lib/md';
  import { formatBytes } from '../../lib/metric-format';
  import SyncStatus from './SyncStatus.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import ProviderIcon from '../../lib/components/ProviderIcon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { metaList, parseFrontmatter, sourceLabel, type SkillGroup, type VariantSource } from './skillGroups';

  // The editor (CodeMirror), the diff and the sync dialog load when opened.
  const ActivityLazy = lazyComponent(() => import('./SkillActivity.svelte'));
  const EditorLazy = lazyComponent(() => import('./SkillEditor.svelte'));
  const DiffLazy = lazyComponent(() => import('../../lib/components/DiffView.svelte'));
  const SyncLazy = lazyComponent(() => import('./SyncProvidersModal.svelte'));
  import { deleteQuestion, installedNote, noteKeptCopies, noteUserOwned, replaceQuestion } from './bundledActions';

  interface Props {
    group: SkillGroup;
    source: VariantSource;
    /** Deleted in another window while its editor holds unsaved text. */
    gone?: boolean;
    tab: DetailTab;
    wsId: string;
    /** Library SKILL.md bodies are in the list payload; others are fetched. */
    libraryBody: string | undefined;
    /** Fetched provider bodies (shared cache with the list’s drift check). */
    bodyOf: (source: VariantSource) => string | undefined;
    onsource: (s: VariantSource) => void;
    ontab: (t: DetailTab) => void;
    onchanged: (select?: { name: string; source: VariantSource }) => void;
    ondeleted: () => void;
    onbody: (source: VariantSource, body: string) => void;
    onreview: () => void;
    onevaluate: () => void;
    /** The Edit tab has unsaved changes (the browser guards skill switches). */
    ondirty?: (dirty: boolean) => void;
    onopenrun?: (id: string) => void;
    /** Open one existing review in the Review tab. */
    onopenreview?: (id: string) => void;
  }
  let { group, source, gone = false, tab, wsId, libraryBody, bodyOf, onsource, ontab, onchanged, ondeleted, onbody, onreview, onevaluate, ondirty, onopenrun, onopenreview }: Props = $props();
  const driftedSet = $derived(new Set(group.driftedSources));

  // Unsaved edits in the Edit tab: leaving the tab (or the copy) unmounts the
  // editor, so ask first instead of silently dropping the draft.
  let editorDirty = $state(false);
  function setDirty(d: boolean): void {
    editorDirty = d;
    ondirty?.(d);
  }
  async function confirmDiscard(): Promise<boolean> {
    if (!editorDirty) return true;
    const ok = await confirmer.ask(`You have unsaved changes to ${group.name}. Leaving the editor discards them.`, { title: 'Discard unsaved changes?', danger: true, confirmLabel: 'Discard', cancelLabel: 'Keep editing' });
    if (ok) setDirty(false);
    return ok;
  }
  async function goTab(t: DetailTab): Promise<void> {
    if (t === tab) return;
    if (tab === 'edit' && !(await confirmDiscard())) return;
    ontab(t);
  }
  async function goSource(s: VariantSource): Promise<void> {
    if (s === source) return;
    if (!(await confirmDiscard())) return;
    onsource(s);
  }

  const variant = $derived(group.variants.find((v) => v.source === source) ?? group.variants[0]);
  const isBundled = $derived(variant.source === 'bundled');
  const hasLibrary = $derived(group.variants.some((v) => v.source === 'library'));
  const driftedProviders = $derived(group.driftedSources.filter((s) => s !== 'bundled' && s !== 'library'));
  let syncOpen = $state(false);
  const bundled = $derived(group.variants.find((v) => v.source === 'bundled'));

  // ---- Load the selected copy’s SKILL.md + file list ----------------------
  let body = $state<string>('');
  let files = $state.raw<SkillFileEntry[]>([]);
  let loading = $state(true);
  let loadError = $state<string | null>(null);
  let loadGeneration = 0;
  let disposed = false;
  onDestroy(() => { disposed = true; loadGeneration++; });

  async function load(name: string, src: VariantSource): Promise<void> {
    const generation = ++loadGeneration;
    comparing = null;
    comparisonRead = compareError = bundledBody = null;
    loading = true;
    loadError = null;
    body = '';
    files = [];
    try {
      const r = await readCopy(name, src);
      if (generation !== loadGeneration) return;
      ({ files, body } = r);
      if (src !== 'library' && src !== 'bundled') onbody(src, body);
    } catch (e) {
      if (generation === loadGeneration) loadError = loadErrorText(e);
    } finally {
      if (generation === loadGeneration) loading = false;
    }
  }
  async function readCopy(name: string, src: VariantSource): Promise<{ files: SkillFileEntry[]; body: string }> {
    if (src === 'bundled') return skillLabApi.getBundled(name);
    if (src !== 'library') return skillLabApi.getProvider(src, name);
    const [fs, f] = await Promise.all([skillLabApi.listFiles(name), skillLabApi.getFile(name, 'SKILL.md')]);
    checkSkillText(f);
    return { files: fs, body: f.content };
  }
  /** The open copy changed elsewhere: the shown text stays until the new one is
   *  here, and for good when the read fails. */
  async function reread(): Promise<void> {
    const generation = loadGeneration, src = variant.source;
    if (loading || gone) return;
    const r = await readCopy(group.name, src).catch(() => null);
    if (!r || generation !== loadGeneration) return;
    files = keepIfSame(files, r.files);
    body = r.body;
    loadError = null;
    if (src !== 'library' && src !== 'bundled') onbody(src, body);
  }
  useResourceSync({ kinds: ['skill'], ignoreOwn: true, refetch: reread });
  const selectionKey = $derived(`${variant.source}:${group.name}`);
  $effect(() => {
    void selectionKey;
    untrack(() => void load(group.name, variant.source));
  });
  // The list re-read the copy's hash (a file edited on disk, a sync).
  const version = $derived(`${selectionKey} ${variant.hash ?? variant.bundledVersion ?? ''}`);
  let shownVersion = '';
  $effect(() => {
    const was = shownVersion;
    shownVersion = version;
    if (was && was !== version && was.startsWith(`${selectionKey} `)) untrack(() => void reread());
  });

  const fm = $derived(parseFrontmatter(body));
  const metaMap = $derived(new Map(fm.meta));
  const rendered = $derived(renderMarkdownGfm(fm.body));
  const SKIP = new Set(['name', 'description', 'category', 'version']);
  const LIST_KEYS = new Set(['allowed-tools', 'allowed_tools', 'tools', 'triggers', 'tags', 'keywords']);
  const extraMeta = $derived(fm.meta.filter(([k]) => !SKIP.has(k)));

  // ---- Compare against the reference copy ----------------------------------
  let comparing = $state<VariantSource | null>(null);
  // A copy that can’t be read ends the "Loading both copies…" wait with a
  // reason instead of leaving it up forever.
  let compareError = $state<string | null>(null);
  let comparisonRead = $state<symbol | null>(null);
  // Reading a provider body rebuilds the group. Keep the open comparison
  // through that update, but retire it if the catalogue reports new files.
  const copyVersions = $derived(JSON.stringify(group.variants.map(v => [v.source, v.hash, v.bundledVersion])));
  $effect(() => {
    void copyVersions;
    comparing = null;
    comparisonRead = compareError = bundledBody = null;
  });
  const refBody = $derived(group.reference === 'library' ? libraryBody : bodyOf(group.reference));
  async function compare(s: VariantSource): Promise<void> {
    const owner = selectionKey;
    const name = group.name;
    const reference = group.reference;
    const generation = loadGeneration;
    if (comparing !== s && tab === 'edit' && !(await confirmDiscard())) return;
    if (disposed || owner !== selectionKey || generation !== loadGeneration) return;
    comparing = comparing === s ? null : s;
    const request = comparisonRead = Symbol();
    compareError = null;
    // The diff lives on Overview, above the rendered SKILL.md.
    if (comparing && tab !== 'overview') ontab('overview');
    if (comparing && s !== 'library' && s !== 'bundled') {
      try {
        const p = await skillLabApi.getProvider(s, name);
        if (disposed || owner !== selectionKey || generation !== loadGeneration || comparing !== s || comparisonRead !== request) return;
        onbody(s, p.body);
      } catch (e) {
        if (disposed || owner !== selectionKey || generation !== loadGeneration || comparing !== s || comparisonRead !== request) return;
        compareError = `Couldn’t read the ${sourceLabel(s)} copy: ${loadErrorText(e)}`;
      }
    }
    if (comparing && reference !== 'library' && reference !== 'bundled') {
      try {
        const p = await skillLabApi.getProvider(reference, name);
        if (disposed || owner !== selectionKey || generation !== loadGeneration || comparing !== s || comparisonRead !== request) return;
        onbody(reference, p.body);
      } catch (e) {
        if (disposed || owner !== selectionKey || generation !== loadGeneration || comparing !== s || comparisonRead !== request) return;
        compareError = `Couldn’t read the ${sourceLabel(reference)} copy: ${loadErrorText(e)}`;
      }
    }
    if (comparisonRead === request) comparisonRead = null;
  }
  let bundledBody = $state<string | null>(null);
  $effect(() => {
    if (comparing === 'bundled' && bundledBody == null) {
      // On failure don’t fake an empty body (that renders as "everything was
      // deleted"); say the bundled copy couldn’t be read.
      const owner = selectionKey;
      let active = true;
      void skillLabApi.getBundled(group.name)
        .then((b) => { if (active && !disposed && owner === selectionKey) bundledBody = b.body; })
        .catch((e) => { if (active && !disposed && owner === selectionKey) compareError = `Couldn’t read the bundled copy: ${loadErrorText(e)}`; });
      return () => { active = false; };
    }
  });
  const compareAfter = $derived(comparing === 'bundled' ? bundledBody : comparing ? bodyOf(comparing) : null);
  const compareBefore = $derived(comparing === 'bundled' ? libraryBody : refBody);

  // ---- Actions ----------------------------------------------------------
  let busy = $state(false);
  async function install(): Promise<void> {
    const name = group.name;
    const owner = selectionKey;
    const generation = loadGeneration;
    const updating = hasLibrary;
    // The one state-aware install / update / replace question.
    const ask = updating ? replaceQuestion(name, bundled?.bundledState, bundled?.bundledVersion) : null;
    if (ask && !(await confirmer.ask(...ask))) return;
    if (disposed || owner !== selectionKey || generation !== loadGeneration) return;
    busy = true;
    try {
      const r = await skillLabApi.install(name);
      if (disposed || owner !== selectionKey || generation !== loadGeneration) return;
      toasts.success(updating ? 'Library copy updated' : 'Installed to library', installedNote(r, updating));
      noteUserOwned(r.user_owned, r.kept_copies);
      onchanged({ name, source: 'library' });
    } catch (e) {
      toastError(`Couldn’t install ${group.name}`, e);
    } finally {
      busy = false;
    }
  }
  async function copyToLibrary(): Promise<void> {
    const name = group.name;
    const owner = selectionKey;
    const generation = loadGeneration;
    if (hasLibrary || busy || loading || loadError) return;
    busy = true;
    try {
      const src = body;
      await skillLabApi.create({ name: group.name, category: group.category === 'uncategorized' ? '' : group.category, description: group.description, body: src });
      if (disposed || owner !== selectionKey || generation !== loadGeneration) return;
      toasts.success('Copied to library', `Only SKILL.md was copied from the ${sourceLabel(variant.source)} copy.`);
      onchanged({ name, source: 'library' });
    } catch (e) {
      toastError(`Couldn’t copy ${group.name} to the library`, e);
    } finally {
      busy = false;
    }
  }
  let driftEl = $state<HTMLDivElement | null>(null);
  function closeCompare(): void {
    const src = comparing;
    comparing = null;
    void tick().then(() => {
      const btn = (src ? driftEl?.querySelector<HTMLElement>(`button[data-compare="${CSS.escape(src)}"]`) : null) ?? driftEl?.querySelector<HTMLElement>('button');
      btn?.focus({ preventScroll: true });
    });
  }
  async function remove(): Promise<void> {
    if (busy) return;
    const name = group.name, owner = selectionKey, generation = loadGeneration;
    if (!(await confirmer.ask(...deleteQuestion(group.name)))) return;
    if (busy || disposed || owner !== selectionKey || generation !== loadGeneration) return;
    busy = true;
    try {
      const r = await skillLabApi.remove(name);
      noteKeptCopies(r?.kept_copies);
      if (disposed || owner !== selectionKey || generation !== loadGeneration) return;
      toasts.success('Skill deleted', group.name);
      ondeleted();
    } catch (e) { toastError(`Couldn’t delete ${group.name}`, e); } finally { busy = false; }
  }
  function more(e: MouseEvent): void {
    const items: MenuItem[] = [
      { label: 'Evaluate', icon: 'target', action: onevaluate },
      ...(!hasLibrary && !isBundled ? [{ label: 'Copy to library', icon: 'copy' as const, disabled: busy || loading || !!loadError, action: () => void copyToLibrary() }] : []),
      ...(hasLibrary && ['ahead', 'modified'].includes(bundled?.bundledState ?? '') ? [{ label: 'Replace with bundled…', icon: 'download' as const, action: () => void install() }] : []),
      ...(hasLibrary ? [{ separator: true }, { label: 'Delete from library…', icon: 'trash' as const, danger: true, action: () => void remove() }] : []),
    ];
    ctxMenu.show(e, items);
  }

  // ---- Tabs (roving, arrow keys) ------------------------------------------
  const TABS: { id: DetailTab; label: string }[] = [
    { id: 'overview', label: 'Overview' },
    // "Files", not "Edit": bundled / provider copies are read-only here.
    { id: 'edit', label: 'Files' },
    { id: 'evals', label: 'Evals' },
    { id: 'usage', label: 'Usage' },
  ];

  let editorFile = $state('SKILL.md');
  function openFile(path: string): void {
    editorFile = path;
    ontab('edit');
  }

  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  $effect(() => { if (compareError) announce(compareError, { assertive: true }); });
</script>

<div class="detail" data-testid="skill-detail">
  <header class="d-head">
    <div class="d-title-row">
      <h2 class="d-name mono" dir="ltr" data-testid="skill-name">{group.name}</h2>
      <SyncStatus state={group.sync} title={group.drift.join('\n')} />
      <div class="skill-actions">
        <button class="btn small" onclick={onreview} data-testid="review-skill"><Icon name="eye" size={12} /> Review</button>
        {#if isBundled}
          {#if !hasLibrary || variant.bundledState === 'update_available'}
            <button class="btn small" disabled={busy} onclick={install}>{hasLibrary ? 'Update library copy' : 'Install to library'}</button>
          {/if}
        {:else if !hasLibrary}
          <button class="btn small" disabled={busy || loading || !!loadError} onclick={copyToLibrary}>Copy to library</button>
        {/if}
        <button class="icon-btn" onclick={more} aria-label="More actions for {group.name}" title="More actions" aria-haspopup="menu"><Icon name="more" size={14} /></button>
      </div>
    </div>
    {#if group.description}<p class="d-desc" title={group.description}>{group.description}</p>{/if}
    <div class="d-meta">
      <span class="chip">{group.category}</span>
      {#if group.variants.length === 1}
        <!-- One copy: a plain label, not a picker that looks selected. -->
        {@const v = group.variants[0]}
        <span class="chip" title="The only copy of this skill">
          {#if v.source === 'library'}<Icon name="book" size={12} />{:else if v.source === 'bundled'}<Icon name="box" size={12} />{:else}<ProviderIcon provider={v.source} size={12} />{/if}
          {sourceLabel(v.source)}
        </span>
      {:else}
      <div class="variants" role="group" aria-label="Copy to show">
        {#each group.variants as v (v.source)}
          <button class="variant" class:active={v.source === variant.source} aria-pressed={v.source === variant.source} onclick={() => goSource(v.source)} data-testid="variant-{v.source}">
            {#if v.source === 'library'}<Icon name="book" size={12} />{:else if v.source === 'bundled'}<Icon name="box" size={12} />{:else}<ProviderIcon provider={v.source} size={12} />{/if}
            {sourceLabel(v.source)}
            {#if driftedSet.has(v.source)}<span class="vdot" title="Differs from {sourceLabel(group.reference)}"></span>{/if}
          </button>
        {/each}
      </div>
      {/if}
    </div>
    {#if group.drift.length > 0}
      <div class="drift" role="note" bind:this={driftEl}>
        <Icon name="warning" size={14} />
        <ul>
          {#each group.drift as note, i (i)}
            {@const s = group.driftedSources[i]}
            <li>
              {note}
              {#if s}
                <button class="btn small ghost" data-compare={s} aria-expanded={comparing === s} onclick={() => compare(s)}>{comparing === s ? 'Hide diff' : `Compare with ${sourceLabel(s === 'bundled' ? 'library' : group.reference)}`}</button>
              {/if}
            </li>
          {/each}
        </ul>
        {#if hasLibrary && driftedProviders.length > 0}
          <button type="button" class="btn small" data-testid="sync-providers-btn" onclick={() => (syncOpen = true)}><Icon name="refresh" size={12} /> Sync to all providers…</button>
        {/if}
      </div>
    {/if}
    <!-- activate="click": leaving Edit can be refused (unsaved changes). -->
    <div class="skill-tabs">
      <Tabs label="Skill detail" tabs={TABS} value={tab} onchange={(id) => void goTab(id)} idBase="skill" activate="click" />
    </div>
  </header>

  <div class="d-body" role="tabpanel" id="skill-panel-{tab}" aria-labelledby="skill-tab-{tab}">
    {#if comparing && tab === 'overview'}
      <section class="compare">
        <div class="compare-head">
          <span class="section-title">{comparing === 'bundled' ? 'Library → Bundled' : `${sourceLabel(group.reference)} → ${sourceLabel(comparing)}`}</span>
          <button class="icon-btn" onclick={closeCompare} aria-label="Close diff" title="Close diff"><Icon name="x" size={14} /></button>
        </div>
        {#if compareError}
          <p class="compare-err">{compareError}</p>
        {:else if comparisonRead || compareBefore == null || compareAfter == null}
          <LoadState what="both copies" loading empty />
        {:else}
          <LazyMount lazy={DiffLazy} what="the diff" variant="panel" props={{ before: compareBefore, after: compareAfter, mode: 'word', contextLines: 3 }} />
        {/if}
      </section>
    {/if}

    {#if loadError && (tab === 'overview' || tab === 'edit')}
      <LoadState what="the {sourceLabel(variant.source)} copy of {group.name}" error={loadError} empty onretry={() => load(group.name, variant.source)} />
    {:else if tab === 'overview'}
      {#if loading && !body}
        <LoadState what={group.name} loading empty rows={5} />
      {:else}
        <div class="overview">
          <aside class="meta card" aria-label="Skill metadata">
            <dl>
              <!-- The header already shows the description (2 lines); repeat it here
                   only when it differs or was clipped there. -->
              {#if metaMap.get('description') && (metaMap.get('description') !== group.description || String(metaMap.get('description')).length > 160)}
                <div class="m-row wide"><dt>Description</dt><dd>{metaMap.get('description')}</dd></div>
              {/if}
              <!-- The header chip already shows the category; repeat only a mismatch. -->
              {#if metaMap.get('category') && metaMap.get('category') !== group.category}
                <div class="m-row"><dt>Category</dt><dd>{metaMap.get('category')}</dd></div>
              {/if}
              {#if metaMap.get('version')}<div class="m-row"><dt>Version</dt><dd>v{metaMap.get('version')}</dd></div>{/if}
              {#each extraMeta as [k, v] (k)}
                <div class="m-row wide">
                  <dt>{k.replace(/[-_]/g, ' ')}</dt>
                  <dd>
                    {#if Array.isArray(v) || LIST_KEYS.has(k)}
                      <span class="chips">{#each metaList(v) as item, i (i)}<span class="chip mono">{item}</span>{/each}</span>
                    {:else}
                      {v}
                    {/if}
                  </dd>
                </div>
              {/each}
              {#if fm.meta.length === 0}
                <div class="m-row wide"><dt>Frontmatter</dt><dd class="dim">None — agents only see the body. Add a description so they know when to use it.</dd></div>
              {/if}
            </dl>
            <div class="m-files">
              <div class="section-title">Files · {files.length}</div>
              <ul>
                {#each files as f (f.path)}
                  <li>
                    <button class="file-link" onclick={() => openFile(f.path)} title="Open {f.path}">
                      <Icon name="file" size={12} /><span class="mono ellipsis" dir="ltr">{f.path}</span><span class="dim size">{formatBytes(f.size)}</span>
                    </button>
                  </li>
                {/each}
              </ul>
            </div>
          </aside>
          <article class="md-body skill-md" data-testid="skill-preview">
            {#if fm.body.trim()}
              <!-- renderMarkdownGfm output goes through the allowlist sanitizer. -->
              {@html rendered}
            {:else}
              <p class="dim">SKILL.md has no body yet.</p>
            {/if}
          </article>
        </div>
      {/if}
    {:else if tab === 'edit' && loading}
      <LoadState what={group.name} loading empty rows={5} />
    {:else if tab === 'edit'}
      <LazyMount lazy={EditorLazy} what="the editor" variant="panel"
        props={{
          name: group.name, source: variant.source, files, skillMd: body, gone, initialFile: editorFile,
          onsaved: (next: SkillFileEntry[], md: string | null | undefined) => {
            files = next;
            if (md != null) {
              body = md;
              onchanged();
            }
          },
          oninstall: install, oncopytolibrary: hasLibrary ? undefined : copyToLibrary, onevaluate, ondirty: setDirty,
        }}
      />
    {:else}
      <LazyMount lazy={ActivityLazy} what="skill activity" variant="panel"
        props={{ group, savedBody: loading || loadError ? null : body, view: tab, wsId,
          onevaluate, onreview, onopenrun, onopenreview, onview: ontab }}
      />
    {/if}
  </div>
</div>

{#if syncOpen && driftedProviders.length > 0}
  <LazyMount lazy={SyncLazy} what="the sync dialog" quiet onerror={() => (syncOpen = false)} props={{ name: group.name, providers: driftedProviders, onclose: () => (syncOpen = false), onsynced: onchanged }} />
{/if}

<style>
  .detail {
    container: skilldetail / inline-size;
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    min-width: 0;
  }
  .d-head {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 14px 20px 0;
    border-bottom: 1px solid var(--border);
  }
  .d-title-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    min-width: 0;
  }
  .skill-actions {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    margin-inline-start: auto;
    gap: 6px;
  }
  .d-name {
    flex: 1 1 14em;
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
    color: var(--text);
    overflow-wrap: anywhere;
    min-width: 0;
  }
  .d-desc {
    margin: 0;
    color: var(--text-dim);
    max-width: 90ch;
    line-height: 1.45;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .d-meta {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .variants {
    display: inline-flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .variant {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 22px;
    padding: 0 8px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 500;
    cursor: pointer;
  }
  .variant:hover {
    background: var(--hover);
    color: var(--text);
  }
  .variant.active {
    background: var(--accent-soft);
    border-color: var(--accent-line);
    color: var(--text);
  }
  .vdot {
    width: 6px;
    height: 6px;
    border-radius: 999px;
    background: var(--status-warn);
  }
  .drift {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    gap: 8px;
    padding: 6px 10px;
    border: 1px solid color-mix(in srgb, var(--warning) 35%, transparent);
    border-radius: var(--radius-m);
    background: var(--warning-soft);
    font-size: var(--fs-s);
    color: var(--text);
  }
  .drift > :global(svg) {
    color: var(--warning);
    margin-top: 4px;
    flex: none;
  }
  .drift ul {
    flex: 1 1 16em;
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .drift li {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  /* The header draws the rule; the strip's underline sits on it. */
  .skill-tabs {
    margin-bottom: -1px;
    min-width: 0;
  }
  .skill-tabs :global(.otabs) {
    border-block-end: 0;
    padding-inline: 0;
  }
  .d-body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 16px 20px 28px;
    display: flex;
    flex-direction: column;
  }
  .compare {
    margin-bottom: 16px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: 8px 10px 10px;
    max-height: 50vh;
    overflow: auto;
    flex: none;
  }
  .compare-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 6px;
  }
  .compare-head .section-title {
    margin: 0;
  }
  .compare-err {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
    overflow-wrap: anywhere;
  }
  .overview {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 300px;
    gap: 20px;
    align-items: start;
  }
  .meta {
    order: 2;
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: 14px;
    position: sticky;
    top: 0;
  }
  .meta dl {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .m-row {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .m-row dt {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    text-transform: capitalize;
  }
  .m-row dd {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text);
    line-height: 1.45;
    overflow-wrap: anywhere;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .chips .chip {
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .m-files .section-title {
    margin: 0 0 4px;
  }
  .m-files ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .file-link {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    height: 24px;
    padding: 0 4px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    font-size: var(--fs-s);
    cursor: pointer;
    text-align: start;
  }
  .file-link:hover {
    background: var(--hover);
  }
  .file-link :global(svg) {
    color: var(--text-dim);
    flex: none;
  }
  .ellipsis {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .size {
    font-size: var(--fs-xs);
    flex: none;
  }
  .skill-md {
    order: 1;
    min-width: 0;
    max-width: 82ch;
    color: var(--text);
  }
  .skill-md :global(h1) {
    font-size: var(--fs-l);
    margin: 0 0 10px;
  }
  .skill-md :global(h2) {
    font-size: var(--fs-m);
    margin: 20px 0 6px;
    padding-bottom: 4px;
    border-bottom: 1px solid var(--border);
  }
  .skill-md :global(h3) {
    font-size: var(--fs-m);
  }
  .skill-md :global(table) {
    border-collapse: collapse;
    display: block;
    overflow-x: auto;
    font-size: var(--fs-s);
    margin: 8px 0;
  }
  .skill-md :global(th),
  .skill-md :global(td) {
    border: 1px solid var(--border);
    padding: 4px 8px;
    text-align: start;
  }
  .skill-md :global(a) {
    color: var(--accent-text);
  }
  .skill-md :global(ul), .skill-md :global(ol) { padding-inline-start: 22px; }
  @container skilldetail (max-width: 760px) { .overview { grid-template-columns: minmax(0, 1fr); } .meta { order: 0; position: static; } }
  @media (max-width: 640px) { .d-head { padding: 12px 14px 0; } .d-body { padding: 12px 14px 24px; } .variant { min-height: var(--hit-min); padding-inline: 10px; } }
</style>
