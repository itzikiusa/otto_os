<script lang="ts">
  // Skills Lab → Skills → Files: the multi-file viewer/editor for one copy of a
  // skill, on the shared CodeEditor (line numbers, markdown highlighting — the
  // same editor as Settings → Context library). Library copies are editable in
  // place (type, then Save / ⌘S; Revert drops the draft); bundled and provider
  // copies are read-only, with the way to make them editable spelled out.
  import { onDestroy, untrack } from 'svelte';
  import { EditorView } from '@codemirror/view';
  import SkillDraftActions from './SkillDraftActions.svelte';
  import type { SkillTabDraft } from './skillTabDrafts';
  import { toastError } from '../../lib/toastError';
  import { loadErrorText } from '../../lib/loadError';
  import type { SkillFileEntry } from '../../lib/api/types';
  import { confirmer } from '../../lib/confirm.svelte';
  import { skillLabApi } from '../../lib/api/skillLab';
  import { ApiError } from '../../lib/api/client';
  import { checkSkillText, sha256Hex } from './sha256';
  import { announceShown } from '../../lib/announce.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { formatBytes } from '../../lib/metric-format';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import ChangedElsewhere from '../../lib/components/ChangedElsewhere.svelte';
  import { changedSpan } from './replaceDoc';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  let previewOpen = $state(false);
  import DiffView from '../../lib/components/DiffView.svelte';
  import CodeEditor from '../../lib/components/CodeEditor.svelte';
  import { sourceLabel } from './skillGroups';
  import { noteKeptCopies } from './bundledActions';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SideRow from '../../lib/components/side/SideRow.svelte';

  interface Props {
    name: string;
    /** "library" | "bundled" | a provider name. */
    source: string;
    files: SkillFileEntry[];
    /** SKILL.md text already loaded by the detail pane. */
    skillMd: string;
    /** The skill was deleted in another window; the draft stays on screen. */
    gone?: boolean;
    /** File to open first (e.g. clicked in Overview). */
    initialFile?: string;
    onsaved: (files: SkillFileEntry[], skillMd: string | null) => void;
    /** Read-only copies: what makes them editable. */
    oninstall?: () => void;
    oncopytolibrary?: () => void;
    /** Jump to Skills Evaluator pre-selected for this skill. */
    onevaluate?: () => void;
    /** Unsaved-edit state, so the parents can ask before a tab / skill switch
     *  unmounts the editor and drops the draft. */
    ondirty?: (dirty: boolean) => void;
  }
  let { name, source, files, skillMd, gone = false, initialFile = 'SKILL.md', onsaved, oninstall, oncopytolibrary, onevaluate, ondirty }: Props = $props();

  const editable = $derived(source === 'library');

  // svelte-ignore state_referenced_locally
  let currentFile = $state(initialFile);
  /** Phone: the open file is pushed over the file list ("‹ Files"); the
   *  editor opens on the first file, Back shows the list. */
  let phoneOpen = $state(true);
  let content = $state('');
  let original = $state('');
  let originalHash = $state<string | null>(null);
  let binary = $state(false);
  let saving = $state(false);
  let loading = $state(false);
  let loadGeneration = 0;
  let disposed = false;
  onDestroy(() => { disposed = true; loadGeneration++; });
  let loadError = $state<string | null>(null);
  // A save refused because the file changed underneath (the self-improvement
  // engine, a review fix, another window): their version, kept beside the
  // person's draft until they pick "Reload theirs" or "Keep mine".
  let conflict = $state<{
    path: string;
    theirs: string | null;
    hash: string | null;
    deleted?: boolean;
    recovered?: boolean;
    lookupError?: string;
    retrying?: boolean;
  } | null>(null);
  const recoveryMessage = $derived(`${currentFile} differs from the version used for this draft. Compare the versions before saving.`);
  let showConflictDiff = $state(false);
  $effect(() => {
    if (!conflict) showConflictDiff = false;
  });
  // Bumped whenever the text is replaced from outside (another file, Revert,
  // a reload) so the uncontrolled CodeEditor remounts on the new document.
  let docKey = $state(0);
  let wrapOverride = $state<Record<string, boolean>>({});
  const wrap = $derived(wrapOverride[currentFile] ?? /\.md$/i.test(currentFile));
  /** The editor holds LF only, whatever line endings the file has. */
  const lf = (text: string): string => text.replace(/\r\n?/g, '\n');
  const savedText = $derived(lf(original));
  const dirty = $derived(editable && lf(content) !== savedText);
  $effect(() => {
    ondirty?.(dirty);
  });
  $effect(() => () => ondirty?.(false));
  // Leaving the page (sidebar, link, back) with an unsaved edit asks first.
  $effect(() => guardUnsaved(() => dirty, { what: currentFile }));

  async function open(path: string): Promise<void> {
    const owner = `${source}:${name}`;
    if (dirty && !(await confirmer.ask(`You have unsaved changes to ${currentFile}. Opening another file discards them.`, { title: 'Discard unsaved changes?', danger: true, confirmLabel: 'Discard', cancelLabel: 'Keep editing' }))) return;
    if (disposed || owner !== `${source}:${name}`) return;
    const generation = ++loadGeneration;
    currentFile = path;
    loadError = null;
    conflict = null;
    fileChanged = false;
    binary = false;
    content = original = '';
    originalHash = null;
    loading = path !== 'SKILL.md';
    if (path === 'SKILL.md') {
      content = original = skillMd;
      originalHash = null;
      docKey++;
      return;
    }
    try {
      if (source === 'library') {
        const r = await skillLabApi.getFile(name, path);
        if (generation !== loadGeneration) return;
        if (!r.binary) checkSkillText(r);
        content = original = r.content;
        originalHash = r.hash ?? null;
        binary = r.binary;
        docKey++;
      } else if (source === 'bundled') {
        content = original = '';
        loadError = 'Install this skill to the library to open its other files.';
      } else {
        const r = await skillLabApi.getProviderFile(source, name, path);
        if (generation !== loadGeneration) return;
        content = original = r.content;
        originalHash = r.hash ?? null;
        binary = r.binary;
        docKey++;
      }
    } catch (e) {
      if (generation === loadGeneration) loadError = loadErrorText(e);
    } finally {
      if (generation === loadGeneration) loading = false;
    }
  }

  // (Re)open when the skill or copy changes.
  let openedFor = '';
  let openedOwner = '';
  $effect(() => {
    const owner = `${source}:${name}`;
    const key = `${owner}:${initialFile}`;
    if (key === openedFor) return;
    openedFor = key;
    // The parent already confirmed leaving the previous skill. Its draft
    // belongs to that owner and must not trigger another file-open prompt
    // under the replacement skill's heading.
    if (owner !== openedOwner) {
      openedOwner = owner;
      content = original = '';
      originalHash = null;
      loadGeneration++;
    }
    currentFile = files.some((f) => f.path === initialFile) ? initialFile : 'SKILL.md';
    untrack(() => void open(currentFile));
  });
  // Keep SKILL.md in step when the parent reloads it (never over a draft).
  $effect(() => {
    const md = skillMd;
    if (currentFile === 'SKILL.md' && md !== original && !untrack(() => dirty)) {
      untrack(() => showNewer(md, null));
    }
  });

  /** A newer saved version of the open, unedited file: change only what
   *  differs, so the caret and scroll position stay. */
  function showNewer(text: string, hash: string | null): void {
    const el = codeEl?.querySelector<HTMLElement>('.cm-content');
    const view = el && EditorView.findFromDOM(el);
    content = original = text;
    originalHash = hash;
    if (view) view.dispatch({ changes: changedSpan(view.state.doc.toString(), lf(text)) });
    else docKey++;
  }
  /** The open file, other than SKILL.md, was saved elsewhere. */
  let fileChanged = $state(false);
  const change = $derived(gone ? 'deleted' : dirty && !saving && !conflict && (currentFile === 'SKILL.md' ? skillMd !== original : fileChanged) ? 'changed' : null);
  async function reread(): Promise<void> {
    const generation = loadGeneration, path = currentFile;
    if (path === 'SKILL.md' || source === 'bundled' || loading || saving || conflict || binary) return;
    const r = await (source === 'library' ? skillLabApi.getFile(name, path) : skillLabApi.getProviderFile(source, name, path)).catch(() => null);
    if (!r || r.binary || generation !== loadGeneration || saving || conflict) return;
    fileChanged = dirty && r.content !== original;
    if (!dirty && r.content !== original) showNewer(r.content, r.hash ?? null);
  }
  useResourceSync({ kinds: ['skill'], ignoreOwn: true, refetch: reread });
  function revert(): void {
    content = original;
    docKey++;
  }

  async function save(): Promise<void> {
    if (!editable || conflict || saving || loading || loadError || binary || !dirty) return;
    const owner = `${source}:${name}`;
    const target = name;
    const path = currentFile;
    const submitted = content;
    const generation = loadGeneration;
    const baseHash = (typeof originalHash === 'string' && originalHash) ? originalHash : sha256Hex(original);
    saving = true;
    try {
      // `if_hash`: what this draft was based on. A newer write on disk turns
      // the save into a 409 instead of silently replacing it.
      const r = await skillLabApi.putFile(target, { path, content: submitted, if_hash: baseHash });
      noteKeptCopies(r.kept_copies); // the edited CLI copy moved either way
      // A save acknowledges only the submitted snapshot, never later typing.
      if (disposed || owner !== `${source}:${name}` || generation !== loadGeneration) return;
      original = submitted;
      fileChanged = false;
      if (typeof originalHash !== 'undefined') originalHash = sha256Hex(submitted);
      onsaved(r.files, path === 'SKILL.md' ? submitted : null);
      toasts.success('Saved', path);
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) await loadTheirs(target, path, owner, generation);
      else toastError(`Couldn’t save ${path}`, e);
    } finally {
      saving = false;
    }
  }

  /** After a 409: fetch the version now on disk. The draft stays in the editor. */
  async function loadTheirs(target: string, path: string, owner: string, generation: number): Promise<void> {
    if (conflict && conflict.path === path) {
      conflict = { ...conflict, retrying: true };
    }
    try {
      const r = await skillLabApi.getFile(target, path);
      if (disposed || owner !== `${source}:${name}` || generation !== loadGeneration) return;
      checkSkillText(r);
      conflict = { path, theirs: r.content, hash: r.hash ?? sha256Hex(r.content) };
    } catch (e) {
      if (disposed || owner !== `${source}:${name}` || generation !== loadGeneration) return;
      if (e instanceof ApiError && e.status === 404) {
        // Truly deleted on disk: "Keep mine" recreates it, "Reload theirs" clears it.
        conflict = { path, theirs: '', hash: null, deleted: true };
      } else {
        // Preserve the user's draft and let them retry loading the disk version
        // rather than pretending the file was emptied on disk.
        conflict = { path, theirs: null, hash: null, lookupError: loadErrorText(e) };
      }
    }
  }

  function reloadTheirs(): void {
    const c = conflict;
    if (!c || c.path !== currentFile || c.theirs === null) return;
    content = original = c.theirs;
    if (typeof originalHash !== 'undefined') originalHash = c.hash;
    conflict = null;
    docKey++;
    if (c.path === 'SKILL.md') onsaved(files, c.theirs);
  }

  async function keepMine(): Promise<void> {
    const c = conflict;
    if (!c || saving || c.path !== currentFile || c.lookupError) return;
    const owner = `${source}:${name}`;
    const target = name;
    const submitted = content;
    const generation = loadGeneration;
    saving = true;
    try {
      // Based on THEIR version now: a third write in between conflicts again.
      const r = await skillLabApi.putFile(target, { path: c.path, content: submitted, ...(c.deleted ? { create_only: true } : { if_hash: c.hash ?? sha256Hex(c.theirs ?? '') }) });
      noteKeptCopies(r.kept_copies);
      if (disposed || owner !== `${source}:${name}` || generation !== loadGeneration) return;
      original = submitted;
      if (typeof originalHash !== 'undefined') originalHash = sha256Hex(submitted);
      conflict = null;
      onsaved(r.files, c.path === 'SKILL.md' ? submitted : null);
      toasts.success('Saved your version', c.path);
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) await loadTheirs(target, c.path, owner, generation);
      else toastError(`Couldn’t save ${c.path}`, e);
    } finally {
      saving = false;
    }
  }

  async function addFile(): Promise<void> {
    const target = name;
    const owner = `${source}:${name}`;
    const generation = loadGeneration;
    const path = await confirmer.promptText('Path inside the skill, for example references/notes.md', {
      title: 'New file',
      confirmLabel: 'Create',
      placeholder: 'references/notes.md',
    });
    if (!path || disposed || owner !== `${source}:${name}` || generation !== loadGeneration) return;
    // An existing path opens that file — "New file" must never empty it (the
    // server also refuses with 409 via `create_only`, for a file the tree
    // doesn't list yet).
    const wanted = path.trim().replace(/^\.?\/+/, '');
    if (files.some((f) => f.path === wanted)) {
      toasts.info('That file already exists', 'Opened it instead.');
      await open(wanted);
      return;
    }
    try {
      const r = await skillLabApi.putFile(target, { path: wanted, content: '', create_only: true });
      noteKeptCopies(r.kept_copies);
      if (disposed || owner !== `${source}:${name}` || generation !== loadGeneration) return;
      onsaved(r.files, null);
      await open(wanted);
    } catch (e) {
      toastError('Couldn’t add the file', e);
    }
  }

  async function deleteFile(path: string): Promise<void> {
    const target = name;
    const owner = `${source}:${name}`;
    const generation = loadGeneration;
    if (
      !(await confirmer.ask(`Delete ${path} from ${name}? The file is removed from the library copy.`, {
        title: 'Delete file',
        confirmLabel: 'Delete',
        danger: true,
      }))
    )
      return;
    try {
      if (disposed || owner !== `${source}:${name}` || generation !== loadGeneration) return;
      noteKeptCopies((await skillLabApi.deleteFile(target, path))?.kept_copies);
      const next = await skillLabApi.listFiles(target);
      if (disposed || owner !== `${source}:${name}` || generation !== loadGeneration) return;
      onsaved(next, null);
      if (currentFile === path) await open('SKILL.md');
    } catch (e) {
      toastError(`Couldn’t delete ${path}`, e);
    }
  }

  // ⌘S inside the editor saves (captured before CodeMirror / the app keymap).
  let codeEl = $state<HTMLElement | null>(null);

  function liveEditor() {
    const el = codeEl?.querySelector<HTMLElement>('.cm-content');
    const view = el && EditorView.findFromDOM(el);
    if (!view) toasts.error('Editor is still loading', 'Wait for the editor, then try again.');
    return view;
  }

  function captureDraft(): SkillTabDraft | null {
    const view = liveEditor();
    if (!view) return null;
    const { anchor, head } = view.state.selection.main;
    return { kind: 'edit', text: view.state.doc.toString(), anchor, head,
      base: originalHash || sha256Hex(original), preview: previewOpen };
  }

  function restoreDraft(draft: SkillTabDraft) {
    if (draft.kind !== 'edit') return;
    const view = liveEditor();
    if (!view) return;
    const hash = originalHash || sha256Hex(original);
    if (hash !== draft.base && original !== draft.text) {
      conflict = { path: currentFile, theirs: original, hash, recovered: true };
    }
    // One transaction keeps the previous text undoable. Saving is still an
    // explicit action, guarded by the version being compared.
    view.dispatch({
      changes: { from: 0, to: view.state.doc.length, insert: draft.text },
      selection: { anchor: draft.anchor, head: draft.head }, scrollIntoView: true,
    });
    content = draft.text;
    previewOpen = draft.preview;
    view.focus();
  }
  $effect(() => {
    const el = codeEl;
    if (!el) return;
    el.addEventListener('keydown', onKey, true);
    return () => el.removeEventListener('keydown', onKey, true);
  });
  function onKey(e: KeyboardEvent): void {
    if (!e.isComposing && (e.metaKey || e.ctrlKey) && e.key === 's' && editable) {
      e.preventDefault();
      void save();
    }
  }
  async function quickEval(): Promise<void> {
    if (!onevaluate) return;
    if (dirty) {
      const ok = await confirmer.ask(
        `Save your changes to ${currentFile} before evaluating ${name}?`,
        { title: 'Save before evaluating?', confirmLabel: 'Save & evaluate', cancelLabel: 'Cancel' },
      );
      if (!ok) return;
      await save();
      if (dirty || disposed) return;
    }
    onevaluate();
  }
</script>

<div class="editor-wrap">
  {#if !editable}
    <div class="ro-note">
      <Icon name="lock" size={14} />
      <span>
        {#if source === 'bundled'}
          Bundled skills are read-only. Install it to the library to edit your own copy.
        {:else}
          This is the {sourceLabel(source)} copy on disk, shown read-only. Copy it to the library to edit it in Otto.
        {/if}
      </span>
      {#if source === 'bundled' && oninstall}
        <button class="btn small" onclick={oninstall}>Install to library</button>
      {:else if oncopytolibrary}
        <button class="btn small" onclick={oncopytolibrary}>Copy to library</button>
      {/if}
    </div>
  {/if}
  <div class="editor">
    <ListDetail module="skills-eval" pane="skill-files" name="Files" open={phoneOpen} onback={() => (phoneOpen = false)}>
      {#snippet list()}
        <ListPane count={files.length} primary={editable ? { icon: 'plus', label: 'New file', onclick: addFile } : undefined} testid="skill-files">
          {#each files as f (f.path)}
            <SideRow
              icon="file"
              title={f.path}
              tip="{f.path} · {formatBytes(f.size)}"
              selected={currentFile === f.path}
              menu={editable && f.path !== 'SKILL.md' ? () => [{ label: `Delete ${f.path}…`, icon: 'trash', danger: true, action: () => void deleteFile(f.path) }] : undefined}
              onclick={() => { phoneOpen = true; void open(f.path); }}
            />
          {/each}
        </ListPane>
      {/snippet}
    <section class="pane">
      <div class="pane-head">
        <span class="mono path" dir="ltr" title={currentFile}>{currentFile}</span>
        {#if dirty}<Badge tone="warn" label="Unsaved" />{/if}
        <span class="grow"></span>
        {#if !loading && !binary && !loadError}
          <button type="button" class="btn small ghost" aria-pressed={wrap} onclick={() => wrapOverride[currentFile] = !wrap}>Wrap</button>
        {/if}
        {#if editable && currentFile === 'SKILL.md' && !loading && !binary && !loadError}
          <SkillDraftActions skill={name} {dirty} disabled={saving || !!conflict} capture={captureDraft} restore={restoreDraft} />
        {/if}
        {#if editable && !loading && !binary && !loadError && !conflict}
          {#if dirty}
            <button class="btn small ghost" onclick={revert} title="Drop your changes to {currentFile}">Revert</button>
          {:else}
            <span class="dim save-hint">Edit in place · ⌘S saves</span>
          {/if}
          <button class="btn small primary" disabled={saving || !dirty} title={dirty ? 'Save (⌘S)' : 'No changes to save'} onclick={save} data-testid="save-skill">{saving ? 'Saving…' : 'Save'}</button>
        {/if}
        {#if onevaluate}
          <button type="button" class="btn small ghost" disabled={saving || !!conflict} onclick={() => void quickEval()} title="Run a quick evaluation of {name} in Skills Evaluator" data-testid="editor-quick-eval">
            <Icon name="target" size={12} /> Quick eval…
          </button>
        {/if}
      </div>
      <ChangedElsewhere {change} noun={gone ? 'skill' : 'file'} onsave="Saving shows both versions first." />
      {#if dirty && !conflict}
        <details class="conflict-diff" bind:open={previewOpen}>
          <summary>Preview local changes before evaluation</summary>
          {#if previewOpen}<DiffView before={original} after={content} mode="word" contextLines={3} />{/if}
        </details>
      {/if}
      {#if conflict && conflict.path === currentFile}
        <div class="conflict" data-testid="skill-conflict" use:announceShown={{ text: conflict.recovered ? recoveryMessage : conflict.lookupError ? `${currentFile} changed since you opened it, and Otto couldn’t load the version on disk. Your draft is still in the editor.` : `${currentFile} changed since you opened it. Your text is still in the editor.`, assertive: true }}>
          <Icon name="warning" size={14} />
          {#if conflict.lookupError}
            <span class="grow">
              {currentFile} changed on disk, and Otto couldn’t load the newer version ({conflict.lookupError}). Your draft is still in the editor; nothing was saved.
            </span>
            <button
              type="button"
              class="btn small primary"
              disabled={conflict.retrying}
              onclick={() => void loadTheirs(name, currentFile, `${source}:${name}`, loadGeneration)}
              data-testid="skill-conflict-retry"
            >{conflict.retrying ? 'Reloading…' : 'Reload disk version'}</button>
          {:else}
            <span class="grow">
              {#if conflict.recovered}
                {recoveryMessage}
              {:else if conflict.deleted}
                {currentFile} was deleted on disk since you opened it. Your text is still in the editor; nothing was saved.
              {:else}
                {currentFile} changed since you opened it — by a review fix, the self-improvement engine or another window. Your text is still in the editor; nothing was saved.
              {/if}
            </span>
            <button
              type="button"
              class="btn small ghost"
              aria-expanded={showConflictDiff}
              onclick={() => (showConflictDiff = !showConflictDiff)}
              title="Compare the version on disk with your draft"
            >{showConflictDiff ? 'Hide diff' : 'Compare'}</button>
            <button class="btn small ghost" onclick={reloadTheirs} disabled={saving} title="Drop your text and load the version on disk">Reload theirs</button>
            <button class="btn small primary" onclick={keepMine} disabled={saving} title="Save your text over the version on disk">{saving ? 'Saving…' : 'Keep mine'}</button>
          {/if}
        </div>
        {#if showConflictDiff && conflict.theirs !== null}
          <div class="conflict-diff" data-testid="skill-conflict-diff">
            <div class="conflict-diff-head">
              <span class="section-title">On disk (theirs) → Your draft (mine)</span>
            </div>
            <DiffView before={conflict.theirs} after={content} mode="word" contextLines={3} />
          </div>
        {/if}
      {/if}
      {#if loadError && source === 'bundled'}
        <!-- Not a failure: a bundled skill's other files open once installed. -->
        <p class="dim msg">{loadError}</p>
      {:else if loading || loadError}
        <LoadState what={currentFile} {loading} error={loadError} empty rows={6} onretry={() => open(currentFile)} />
      {:else if binary}
        <p class="dim msg">Binary file — not editable here.</p>
      {:else}
        <div class="code" dir="ltr" bind:this={codeEl} data-testid={editable ? 'skill-editor' : 'skill-view'}>
          {#key docKey}
            <CodeEditor
              path={`${name}/${currentFile}`}
              root=""
              {content}
              language={currentFile.toLowerCase().endsWith('.md') ? 'md' : undefined}
              {wrap}
              readOnly={!editable}
              onchange={(v) => (content = v)}
            />
          {/key}
        </div>
      {/if}
    </section>
    </ListDetail>
  </div>
</div>

<style>
  .editor-wrap {
    display: flex;
    flex-direction: column;
    gap: 10px;
    height: 100%;
    min-height: 0;
  }
  .ro-note {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    font-size: var(--fs-s);
    color: var(--text);
  }
  .ro-note > span {
    flex: 1;
  }
  .ro-note > :global(svg) {
    color: var(--text-dim);
  }
  .editor {
    flex: 1;
    min-height: 320px;
    display: flex;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
    background: var(--surface);
  }
  .pane {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }
  .pane-head {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 36px;
    flex-wrap: wrap;
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
  }
  .path {
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .code {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .code > :global(*) {
    flex: 1;
    min-height: 0;
  }
  .conflict {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    padding: 8px 10px;
    border-bottom: 1px solid var(--border);
    background: var(--warning-soft);
    font-size: var(--fs-s);
    color: var(--text);
  }
  .conflict > :global(svg) {
    flex: none;
    color: var(--warning);
  }
  .conflict .grow {
    flex: 1 1 220px;
    min-width: 0;
  }
  .conflict-diff {
    padding: 8px 10px 10px;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
    max-height: 40vh;
    overflow: auto;
    flex: none;
  }
  .conflict-diff-head {
    margin-bottom: 6px;
  }
  .conflict-diff-head .section-title {
    margin: 0;
  }
  .save-hint {
    font-size: var(--fs-xs);
  }
  .msg {
    padding: 14px;
    margin: 0;
  }
</style>
