<script lang="ts">
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { toastError } from '../../lib/toastError';
  import { onTabKey } from '../../lib/tabKeys';
  import { sectionLabel } from './sections';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import SectionIntro from './SectionIntro.svelte';
  import { router } from '../../lib/router.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  // Context Library (root-only): author and edit the Otto-owned library of
  // skills, souls, and context snippets — the single source of truth that gets
  // materialized into each workspace's CLIs. Also sets the instance-wide default
  // soul. Library writes are root-only on the server; this page is gated to root
  // in Settings.svelte, mirroring Providers/Users/Daemon.
  import { contextApi } from '../../lib/api/context';
  import { skillLabApi } from '../../lib/api/skillLab';
  import { latestOnly } from '../../lib/latest';
  import type {
    LibraryContext,
    LibrarySkill,
    LibrarySoul,
  } from '../../lib/api/types';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SideRow from '../../lib/components/side/SideRow.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import CodeEditor from '../../lib/components/CodeEditor.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { initialSelection, rememberSelection } from '../../lib/lastSelection';

  // ---------------------------------------------------------------------------
  // State
  // ---------------------------------------------------------------------------

  type Tab = 'skills' | 'souls' | 'context';
  const purpose: Record<Tab, string> = {
    skills: 'Reusable tasks, such as code review, available to agents in new sessions.',
    souls: 'A persona, such as a concise reviewer, sets the voice of new sessions in workspaces that select it.',
    context: 'Shared instructions, such as build steps, give agents project guidance when sessions start.',
  };
  const TABS: Tab[] = ['skills', 'souls', 'context'];

  // A library entry as shown in the list (skills carry a description).
  interface Entry {
    name: string;
    description?: string;
  }

  let tab: Tab = $state('skills');
  /** Phone: the editor is pushed over the list ("‹ Skills"). */
  let phoneOpen = $state(false);
  let entries: Entry[] = $state.raw([]);
  let defaultSoul: string | null = $state(null);
  let defaultBusy = $state(false);
  let defaultError = $state('');
  const inventory = latestOnly();
  const detail = latestOnly();
  let loading = $state(false);
  let loadError = $state('');

  // Editor pane state.
  let selected: string | null = $state(null); // entry name being edited; null = none
  let isNew = $state(false);
  let editName = $state('');
  let editBody = $state('');
  // The body/name as loaded, so switching away can warn about unsaved edits
  // (they used to vanish silently on a tab or entry click).
  let loadedName = $state('');
  let loadedBody = $state('');
  let bodyLoading = $state(false);
  let bodyError = $state('');
  let saving = $state(false);
  let nameError = $state('');
  // CodeEditor is uncontrolled after mount — bump to remount it on a new body.
  let editorKey = $state(0);

  const TAB_META: Record<Tab, { label: string; singular: string; ext: string }> = {
    skills: { label: 'Skills', singular: 'skill', ext: 'md' },
    souls: { label: 'Souls', singular: 'soul', ext: 'md' },
    context: { label: 'Context', singular: 'context snippet', ext: 'md' },
  };

  const meta = $derived(TAB_META[tab]);
  const dirty = $derived(selected !== null && !bodyLoading && (editName !== loadedName || editBody !== loadedBody));
  // Leaving Settings (or this page) with unsaved edits asks first.
  $effect(() => guardUnsaved(() => dirty, { what: isNew ? `the new ${meta.singular}` : `“${loadedName}”` }));

  // CodeEditor wants a path (for language detection) + a root. The library is not
  // a real workspace dir, so root is empty (LSP simply won't attach — fine for md).
  const editorPath = $derived(`${editName || 'untitled'}.md`);

  // ---------------------------------------------------------------------------
  // Load lists on tab change
  // ---------------------------------------------------------------------------

  $effect(() => {
    void loadTab(tab);
  });

  $effect(() => {
    void loadDefaultSoul();
  });

  async function fetchEntries(t: Tab): Promise<Entry[]> {
    if (t === 'skills') {
      const list = await contextApi.listSkills();
      return list.map((s: LibrarySkill) => ({ name: s.name, description: s.description }));
    }
    if (t === 'souls') {
      const list = await contextApi.listSouls();
      return list.map((s: LibrarySoul) => ({ name: s.name }));
    }
    const list = await contextApi.listContext();
    return list.map((c: LibraryContext) => ({ name: c.name }));
  }

  /** Load a tab's list and open an entry: `open` if given, else the
   *  remembered/first one — never a bare "pick one" pane when items exist. */
  async function loadTab(t: Tab, open?: string): Promise<void> {
    const request = inventory.begin();
    loading = true;
    try {
      const list = await fetchEntries(t);
      if (!request.current || tab !== t) return;
      entries = list;
      loadError = '';
      const pick = open && list.some((e) => e.name === open) ? open : initialSelection(`context-library.${t}`, list, (e) => e.name);
      if (pick) void openEntry(pick);
      else closeEditor();
    } catch (e) {
      if (!request.current || tab !== t) return;
      loadError = loadErrorText(e);
    } finally {
      if (request.current && tab === t) loading = false;
    }
  }

  // Another client changed the library (`resource_changed` kind `skill`):
  // re-read this tab's list (and the default soul) without touching the
  // editor. An entry open here that was deleted closes — unless it holds
  // unsaved edits, which stay (saving recreates it).
  let refreshSeq = 0;
  let goneEntry = $state<{ name: string; kept: boolean } | null>(null);
  async function refreshList(): Promise<void> {
    const t = tab, seq = ++refreshSeq;
    if (t === 'souls') void loadDefaultSoul();
    try {
      const list = await fetchEntries(t);
      if (seq === refreshSeq && tab === t && !loading) entries = list;
    } catch { /* the next cue or a reload retries; the shown list stays */ }
  }
  useResourceSync({
    kinds: ['skill'],
    refetch: refreshList,
    openId: () => (isNew ? null : selected),
    has: (name) => entries.some((e) => e.name === name),
    onOpenDeleted: (name) => {
      goneEntry = { name, kept: dirty };
      if (!dirty) closeEditor();
    },
  });

  let defaultSoulReqId = 0;
  async function loadDefaultSoul(): Promise<void> {
    const reqId = ++defaultSoulReqId;
    defaultBusy = true;
    defaultError = '';
    try {
      const resp = await contextApi.getDefaultSoul();
      if (reqId !== defaultSoulReqId) return;
      defaultSoul = resp.name;
    } catch (e) {
      if (reqId === defaultSoulReqId) defaultError = loadErrorText(e);
    } finally { if (reqId === defaultSoulReqId) defaultBusy = false; }
  }

  // ---------------------------------------------------------------------------
  // Editor pane
  // ---------------------------------------------------------------------------

  /** Ask before throwing away unsaved edits. Resolves true when it's OK to go on. */
  async function okToLeave(): Promise<boolean> {
    if (!dirty) return true;
    return confirmer.ask(
      `Your changes to ${isNew ? `the new ${meta.singular}` : `“${loadedName}”`} haven’t been saved.`,
      { title: 'Discard changes?', danger: true, confirmLabel: 'Discard' },
    );
  }

  function closeEditor(): void {
    detail.cancel();
    bodyLoading = false;
    selected = null;
    isNew = false;
    editName = '';
    editBody = '';
    loadedName = '';
    loadedBody = '';
    nameError = '';
    bodyError = '';
  }

  async function switchTab(t: Tab): Promise<void> {
    if (saving || t === tab || !(await okToLeave())) return;
    closeEditor();
    entries = [];
    tab = t;
  }

  async function startNew(): Promise<void> {
    if (saving || !(await okToLeave())) return;
    closeEditor();
    isNew = true;
    selected = '';
    phoneOpen = true;
    editorKey++;
    queueMicrotask(() => document.getElementById('lib-name')?.focus());
  }

  async function pickEntry(name: string): Promise<void> {
    if (saving) return;
    phoneOpen = true;
    if (name === selected && !isNew) return;
    if (!(await okToLeave())) return;
    void openEntry(name);
  }

  async function openEntry(name: string): Promise<void> {
    // Different tabs can have identically named entries, and a rapid
    // A → B → A selection can resolve the first A last.
    const request = detail.begin();
    isNew = false;
    selected = name;
    editName = name;
    loadedName = name;
    editBody = '';
    loadedBody = '';
    nameError = '';
    bodyError = '';
    bodyLoading = true;
    rememberSelection(`context-library.${tab}`, name);
    try {
      let body: string;
      if (tab === 'skills') body = (await contextApi.getSkill(name)).body;
      else if (tab === 'souls') body = (await contextApi.getSoul(name)).body;
      else body = (await contextApi.getContext(name)).body;
      if (!request.current) return;
      editBody = body;
      loadedBody = body;
      editorKey++;
    } catch (e) {
      if (request.current) bodyError = loadErrorText(e);
    } finally {
      if (request.current) bodyLoading = false;
    }
  }

  // ---------------------------------------------------------------------------
  // Save (create / update / rename = new name). The server upserts by name, so
  // renaming is "save under a new name"; we delete the old name afterwards.
  // ---------------------------------------------------------------------------

  async function save(): Promise<void> {
    if (saving || loading || bodyLoading || bodyError || selected === null) return;
    const target = tab;
    const body = editBody;
    const name = editName.trim();
    if (name === '') {
      nameError = `Give this ${meta.singular} a name first.`;
      return;
    }
    if (!/^[A-Za-z0-9_-]+$/.test(name)) {
      nameError = 'Use letters, numbers, “-” and “_” only.';
      return;
    }
    const previous = isNew ? null : selected;
    // A case-only rename on the default macOS filesystem would write and
    // then remove the very same file.
    if (name !== previous && entries.some((e) => e.name.toLowerCase() === name.toLowerCase())) {
      nameError = 'This name is already in use. Choose a different name.';
      return;
    }
    nameError = '';
    saving = true;
    try {
      // The single-document endpoint writes SKILL.md only. Renaming a
      // package through it would retire all its supporting files.
      if (target === 'skills' && previous && previous !== name) {
        const files = await skillLabApi.listFiles(previous);
        if (files.length !== 1 || files[0].path !== 'SKILL.md') {
          nameError = 'This skill has supporting files. Keep its original name to save changes here.';
          return;
        }
      }
      if (target === 'skills') await contextApi.putSkill(name, body);
      else if (target === 'souls') await contextApi.putSoul(name, body);
      else await contextApi.putContext(name, body);

      // Rename: the name changed on an existing entry → remove the old one.
      if (previous && previous !== name) {
        try {
          if (target === 'skills') await contextApi.deleteSkill(previous);
          else if (target === 'souls') await contextApi.deleteSoul(previous);
          else await contextApi.deleteContext(previous);
        } catch (e) {
          // The new entry exists. Reopen it and show the actual result of
          // the second operation instead of inviting a blind second write.
          toastError(`Saved “${name}” but couldn’t remove “${previous}”`, e);
          await loadTab(target, name);
          return;
        }
      }

      toasts.success(`${meta.singular[0].toUpperCase()}${meta.singular.slice(1)} saved`, name);
      // Mark clean before reloading so the reload doesn't ask to discard.
      loadedName = name;
      loadedBody = body;
      isNew = false;
      selected = name;
      await loadTab(target, name);
    } catch (e) {
      toastError(`Couldn’t save the ${meta.singular}`, e);
    } finally {
      saving = false;
    }
  }

  // ---------------------------------------------------------------------------
  // Delete
  // ---------------------------------------------------------------------------

  async function remove(name: string): Promise<void> {
    if (saving) return;
    const target = tab;
    if (
      !(await confirmer.ask(
        `Delete the ${meta.singular} “${name}” from the library? Workspaces stop receiving it at their next session spawn.`,
        {
          title: `Delete ${meta.singular}`,
          danger: true, confirmLabel: 'Delete',
        },
      ))
    )
      return;
    if (saving || target !== tab || name !== selected) return;
    saving = true;
    try {
      if (target === 'skills') await contextApi.deleteSkill(name);
      else if (target === 'souls') await contextApi.deleteSoul(name);
      else await contextApi.deleteContext(name);
      toasts.info(`Deleted ${name}`);
      if (selected === name) closeEditor();
      rememberSelection(`context-library.${tab}`, null);
      await loadTab(target);
    } catch (e) {
      toastError(`Couldn’t delete ${name}`, e);
    } finally {
      saving = false;
    }
  }

  // ---------------------------------------------------------------------------
  // Global default soul
  // ---------------------------------------------------------------------------

  async function setDefaultSoul(name: string): Promise<void> {
    if (defaultBusy || defaultError) return;
    defaultBusy = true;
    try {
      const resp = await contextApi.setDefaultSoul(name);
      defaultSoul = resp.name;
      toasts.success('Default soul updated', resp.name ?? 'None');
    } catch (e) {
      defaultError = loadErrorText(e);
      toastError('Couldn’t set the default soul', e);
    } finally {
      defaultBusy = false;
    }
  }
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('context-library')} subtitle="Otto’s library of skills, souls and context snippets">
    {#snippet actions()}
      {#if selected !== null}
        <button
          class="btn small primary"
          disabled={saving || loading || bodyLoading || !!bodyError || (!dirty && !isNew)}
          title={dirty || isNew ? `Save this ${meta.singular}` : 'No unsaved changes'}
          onclick={save}
        >
          {saving ? 'Working…' : isNew ? `Create ${meta.singular}` : 'Save'}
        </button>
      {/if}
    {/snippet}
    {#snippet tabs()}
      <!-- A real tablist: ←/→, Home/End. -->
      <div class="segmented" role="tablist" aria-label="Library">
        {#each TABS as t (t)}
          <button
            id={`lib-tab-${t}`}
            role="tab"
            disabled={saving}
            aria-selected={tab === t}
            aria-controls="lib-panel"
            tabindex={tab === t ? 0 : -1}
            class:active={tab === t}
            onclick={() => void switchTab(t)}
            onkeydown={onTabKey}
          >
            {TAB_META[t].label}
          </button>
        {/each}
      </div>
    {/snippet}
  </PageHeader>
  <PageBody fill padded={false}>
  <p class="purpose">{purpose[tab]}</p>
  {#if goneEntry}
    <Notice title={`“${goneEntry.name}” was deleted`} ondismiss={() => (goneEntry = null)} dismissLabel="Dismiss the deleted-entry notice">
      {goneEntry.kept ? 'It was removed on another device. Your unsaved edits are still open — Save to recreate it.' : 'It was removed on another device, so it was closed.'}
    </Notice>
  {/if}
  <div id="lib-panel" class="lib-panel" role="tabpanel" aria-labelledby={`lib-tab-${tab}`} inert={saving}>
    <LoadState what={`library ${meta.label.toLowerCase()}`} {loading} error={loadError} empty={loading || !!loadError} rows={4} onretry={() => void loadTab(tab)}>
      <ListDetail module="settings" pane="context-library" name={meta.label} open={phoneOpen} onback={() => (phoneOpen = false)} empty={entries.length === 0 && !isNew} legacy={{ w: 'settings.contextLibrary.listW' }}>
        {#snippet list()}
          <ListPane count={entries.length} primary={{ icon: 'plus', label: `New ${meta.singular}`, onclick: () => void startNew() }} testid="context-library-list">
            {#if isNew}
              <SideRow title={editName.trim() || `New ${meta.singular}`} meta="Not saved yet" selected onclick={() => {}} />
            {/if}
            {#each entries as e (e.name)}
              <SideRow title={e.name} meta={e.description || undefined} tip={e.description ? `${e.name} — ${e.description}` : e.name} selected={selected === e.name && !isNew} onclick={() => void pickEntry(e.name)} />
            {/each}
          </ListPane>
        {/snippet}
        <div class="lib-content">
          <SectionIntro>Edits apply to new sessions, and skills can also be installed in <button type="button" class="intro-link" onclick={() => router.go('skills-eval/bundled')}>Skills Lab → Bundled</button> or edited and tested in <button type="button" class="intro-link" onclick={() => router.go('skills-eval')}>Skills Lab</button>.</SectionIntro>
          <!-- Default soul selector (souls tab only) -->
          {#if tab === 'souls' && (entries.length > 0 || defaultSoul || defaultError)}
            <div class="default-soul field">
              {#if defaultError}
                <LoadState what="the default soul" variant="compact" error={defaultError} empty onretry={() => void loadDefaultSoul()} />
              {:else}
              <label for="lib-default-soul">Global default soul</label>
              <select
                id="lib-default-soul"
                class="input"
                value={defaultSoul ?? ''}
                disabled={defaultBusy}
                onchange={(e) => setDefaultSoul(e.currentTarget.value)}
              >
                <option value="">{defaultBusy ? 'Checking…' : 'None'}</option>
                {#if defaultSoul && !entries.some(e => e.name === defaultSoul)}
                  <option value={defaultSoul} disabled>{defaultSoul} (missing)</option>
                {/if}
                {#each entries as e (e.name)}
                  <option value={e.name}>{e.name}</option>
                {/each}
              </select>
              <span class="hint">Used by any workspace whose soul is set to “Global default”.</span>
              {/if}
            </div>
          {/if}
          {#if entries.length === 0 && !isNew}
            <EmptyState
              variant="panel"
              icon="book"
              title={`No ${meta.label.toLowerCase()} yet`}
              body={tab === 'skills'
                ? 'Library skills are materialized into every workspace’s agent CLIs. Install bundled ones from Skills Lab → Skills, or write your own.'
                : tab === 'souls'
                  ? 'A soul is a persona injected into every interaction in a workspace.'
                  : 'Context snippets are reusable markdown blocks added to agent context.'}
              actionLabel={`New ${meta.singular}`}
              actionIcon="plus"
              onaction={() => void startNew()}
            />
          {:else}
          <div class="editor-pane">
          {#if selected === null}
            <EmptyState
              icon="book"
              title={`${entries.length} ${entries.length === 1 ? meta.singular : meta.label.toLowerCase()} in the library`}
              body={`Open one from the list to edit it, or add a new ${meta.singular}.`}
              actionLabel={`New ${meta.singular}`}
              actionIcon="plus"
              onaction={() => void startNew()}
            />
          {:else}
            <div class="field">
              <label for="lib-name">Name</label>
              <input dir="ltr"
                id="lib-name"
                class="input mono"
                bind:value={editName}
                disabled={saving || bodyLoading || !!bodyError}
                spellcheck="false"
                autocomplete="off"
                placeholder={tab === 'skills' ? 'support-triage-router' : 'otto'}
                aria-invalid={nameError ? 'true' : undefined}
                aria-describedby="lib-name-hint"
                oninput={() => (nameError = '')}
              />
              {#if nameError}
                <span class="field-err" id="lib-name-hint" use:announceShown={{ text: nameError, assertive: true }}>{nameError}</span>
              {:else}
                <span class="hint" id="lib-name-hint">
                  Letters, numbers, “-” and “_” only. Changing the name of an existing entry renames it.
                </span>
              {/if}
            </div>

            <div class="editor-label">
              Body (markdown)
              {#if dirty}<span class="unsaved">Unsaved changes</span>{/if}
            </div>
            <div class="editor-box">
              {#if bodyLoading || bodyError}
                <LoadState what={`“${selected}”`} loading={bodyLoading} error={bodyError || null} empty rows={4} onretry={() => selected && void openEntry(selected)} />
              {:else}
                {#key editorKey}
                  <CodeEditor
                    path={editorPath}
                    root=""
                    content={editBody}
                    language="md"
                    wrap
                    readOnly={saving}
                    placeholder={tab === 'skills'
                      ? 'Markdown: front matter (name, description), then the instructions'
                      : `Write the ${meta.singular} in markdown`}
                    onchange={(v) => (editBody = v)}
                  />
                {/key}
              {/if}
            </div>

            <div class="actions">
              {#if !isNew && selected}
                <button class="btn small danger" onclick={() => selected && remove(selected)}>
                  <Icon name="trash" size={12} /> Delete…
                </button>
              {:else}
                <button class="btn small ghost" onclick={() => { closeEditor(); if (entries[0]) void openEntry(entries[0].name); }}>
                  Cancel
                </button>
              {/if}
            </div>
          {/if}
          </div>
          {/if}
        </div>
      </ListDetail>
    </LoadState>
  </div>
  </PageBody>
</div>

<style>
  .purpose { margin: 8px 16px; color: var(--text-dim); font-size: var(--fs-s); }
  /* Section chrome: shared PageHeader bar + scrolling PageBody. */
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .lib-panel {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .lib-content {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 20px 24px 32px;
  }
  .default-soul {
    max-width: 360px;
    margin: 0;
  }
  .hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .field-err {
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .editor-pane {
    max-width: 1000px;
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }
  .editor-pane .field {
    margin: 0;
  }
  .editor-label {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
  }
  .unsaved {
    font-weight: 400;
    color: var(--warning);
  }
  .editor-box {
    height: 420px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    overflow: hidden;
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  @media (max-width: 640px) {
    .lib-content {
      padding: 14px 16px 24px;
    }
  }
</style>
