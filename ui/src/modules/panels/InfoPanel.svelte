<script lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  import { NO_WORKSPACE } from '../../lib/labels';
  // Info tab: rich macOS Inspector for the active agent session AND a true
  // Workspace Inspector when no session is focused.
  import { ws } from '../../lib/stores/workspace.svelte';
  import { events } from '../../lib/events.svelte';
  import { router } from '../../lib/router.svelte';
  import { openFile } from '../../lib/stores/openfile.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { toastError } from '../../lib/toastError';
  import { toasts } from '../../lib/toast.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { isHttpUrl } from '../../lib/safeUrl';
  import { sessionState } from '../../lib/status';
  import { sessionWord } from '../../lib/statusWords';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const AttachIssueView = lazyComponent(() => import('../agents/AttachIssue.svelte')); // ui-guards: allow — the one issue picker
  import FolderPicker from '../../lib/components/LazyFolderPicker.svelte';
  import type { AttachedIssue } from '../../lib/api/types';
  import { allProviders, defaultAgentProvider } from '../../lib/providers';
  import ProviderIcon from '../../lib/components/ProviderIcon.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { confirmFreshRestart } from '../../lib/freshRestart';
  import { tick } from 'svelte';

  const session = $derived(ws.activeSession);
  const workspace = $derived(ws.current);
  const attachedIssue = $derived(
    (session?.meta?.issue as AttachedIssue | undefined) ?? null,
  );
  const modelName = $derived(
    typeof session?.meta?.model === 'string' && session.meta.model.trim() ? (session.meta.model as string) : null,
  );
  const statusKind = $derived(
    session
      ? sessionState(
          session,
          ws.statusMap[session.id] ?? session.status,
          ws.needsYou[session.id] === true,
          { stale: events.state !== 'connected' },
        )
      : null,
  );
  const statusText = $derived(!statusKind ? '' : statusKind.key === 'suspended' ? statusKind.label : sessionWord(statusKind).word);
  const canEdit = $derived(session ? ws.canEditSession(session) : false);

  const providers = $derived(allProviders());
  const canAdmin = $derived(ws.myRole === 'admin');
  const wsDefaultAgent = $derived(
    typeof workspace?.settings?.default_provider === 'string'
      ? (workspace.settings.default_provider as string)
      : '',
  );
  const activeAgentCount = $derived(ws.agentSessions.length);
  const workingAgentCount = $derived(ws.workingCount);

  async function onDefaultAgentChange(e: Event): Promise<void> {
    const sel = e.currentTarget as HTMLSelectElement;
    const prev = wsDefaultAgent;
    const value = sel.value;
    try {
      await ws.saveDefaultAgent(value);
      toasts.info(
        value === '' ? 'Workspace uses the global default agent' : `Workspace default agent: ${value}`,
      );
    } catch (err) {
      sel.value = prev;
      toastError('Couldn’t save default agent', err);
    }
  }

  const extraDirs = $derived(
    Array.isArray(session?.meta?.extra_dirs)
      ? (session!.meta!.extra_dirs as string[])
      : [],
  );

  let attachOpen = $state(false);
  let folderPickerOpen = $state(false);
  let editingTitle = $state<string | null>(null);
  const activeId = $derived(session?.id);
  $effect.pre(() => {
    void activeId;
    editingTitle = null;
    attachOpen = false;
    folderPickerOpen = false;
  });
  let titleDraft = $state('');
  let titleSaving = $state(false);
  let titleInput = $state<HTMLInputElement | null>(null);

  async function startRename(): Promise<void> {
    if (!session || !canEdit) return;
    titleDraft = session.title;
    editingTitle = session.id;
    await tick();
    titleInput?.focus();
    titleInput?.select();
  }

  async function commitRename(): Promise<void> {
    if (!session || editingTitle !== session.id || titleSaving) return;
    const next = titleDraft.trim();
    editingTitle = null;
    if (!next || next === session.title) return;
    titleSaving = true;
    try {
      await ws.renameSession(session.id, next);
      toasts.info('Session renamed', next);
    } catch (e) {
      toastError('Couldn’t rename session', e);
    } finally {
      titleSaving = false;
    }
  }

  function onTitleKey(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter') { e.preventDefault(); void commitRename(); }
    else if (e.key === 'Escape') { e.preventDefault(); editingTitle = null; }
  }

  async function copyVal(val: string, label: string): Promise<void> {
    await copyWithToast(val, label);
  }

  function openInIde(path: string): void {
    router.go(`ide?${new URLSearchParams({ root: path }).toString()}`);
  }

  async function archiveCurrent(): Promise<void> {
    if (!session || !canEdit) return;
    const id = session.id;
    const ok = await confirmer.ask(
      `Archive “${session.title}”? Its process stops and its conversation moves to History.`,
      { title: 'Archive session?', confirmLabel: 'Archive session', danger: true },
    );
    if (!ok || session?.id !== id || !canEdit) return;
    try {
      await ws.archiveSession(id); // Store owns the Undo toast and advances focus.
    } catch (e) {
      toastError('Couldn’t archive session', e);
    }
  }

  const INFO_DT_FMT = getDateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
  function fmt(iso: string): string {
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? iso : INFO_DT_FMT.format(d);
  }

  async function detach(): Promise<void> {
    if (!session) return;
    try {
      await ws.detachIssue(session.id);
      toasts.info('Issue detached');
    } catch (e) {
      toastError('Couldn’t detach the issue', e);
    }
  }

  async function applyDirs(dirs: string[], verb: 'added' | 'removed'): Promise<void> {
    if (!session) return;
    const id = session.id;
    if (ws.statusMap[id] === 'working') {
      const ok = await confirmer.ask(
        `“${session.title}” is working right now. Changing its folders restarts it, which stops its current turn (it resumes its saved conversation where it can).`,
        { title: 'Restart working session?', confirmLabel: `Restart and ${verb === 'added' ? 'add' : 'remove'} folder`, danger: true },
      );
      if (!ok || session?.id !== id) return;
    }
    const choice = await confirmFreshRestart(session, confirmer, { canSaveOnly: true });
    if (choice === 'cancel' || session?.id !== id) return;
    try {
      await ws.updateSessionMeta(id, { extra_dirs: dirs });
      if (choice === 'save') {
        toasts.success(verb === 'added' ? 'Folder added' : 'Folder removed', 'Saved — applies to the next session.');
        return;
      }
      await ws.restartSession(id, { quiet: true });
      toasts.success(verb === 'added' ? 'Folder added' : 'Folder removed', 'The session restarted with the new folders.');
    } catch (e) {
      toastError(verb === 'added' ? 'Couldn’t add the folder' : 'Couldn’t remove the folder', e);
    }
  }

  async function addDir(path: string): Promise<void> {
    folderPickerOpen = false;
    if (extraDirs.includes(path)) {
      toasts.info('Already added', path);
      return;
    }
    await applyDirs([...extraDirs, path], 'added');
  }

  async function removeDir(dir: string): Promise<void> {
    await applyDirs(extraDirs.filter((d) => d !== dir), 'removed');
  }
</script>

{#if !session && !workspace}
  <EmptyState icon="info" title={NO_WORKSPACE} body="Its details show here." />
{:else}
  <div class="info">
    {#if session}
      <section class="info-card">
        <div class="section-head">
          <span class="section-title">Session</span>
          {#if statusKind}
            <span class="status-pill st-{statusKind.key}" data-testid="info-status">
              <span class="st-dot" aria-hidden="true"></span>
              {statusText}
            </span>
          {/if}
        </div>
        <div class="title-row">
          {#if editingTitle}
            <input
              bind:this={titleInput}
              bind:value={titleDraft}
              dir="auto"
              class="input title-input"
              aria-label="Session title"
              onkeydown={onTitleKey}
              onblur={() => void commitRename()}
            />
          {:else}
            <span class="session-title" title={session.title}>{session.title}</span>
            {#if canEdit}
              <button type="button" class="icon-btn mini-btn" title="Rename session" aria-label="Rename session" onclick={() => void startRename()}>
                <Icon name="edit" size={12} />
              </button>
            {/if}
          {/if}
        </div>
        <dl class="kv-grid">
          <dt>Provider</dt>
          <dd class="val-flex">
            <ProviderIcon provider={session.provider} size={13} />
            <span>{session.provider}</span>
            {#if modelName}<Badge tone="neutral" label={modelName} />{/if}
          </dd>

          <dt>Started</dt>
          <dd title={fmt(session.created_at)}>Started {rel(session.created_at)}</dd>

          <dt>ID</dt>
          <dd class="val-copy">
            <span class="mono ellipsis" title={session.id}>{session.id.slice(0, 12)}</span>
            <button type="button" class="icon-btn mini-btn" title="Copy session ID" aria-label="Copy session ID" onclick={() => void copyVal(session.id, 'session ID')}>
              <Icon name="copy" size={12} />
            </button>
          </dd>

          {#if session.cwd}
            <dt>Folder</dt>
            <dd class="val-stack">
              <div class="val-copy">
                <span class="mono ellipsis" dir="ltr" title={session.cwd}>{session.cwd}</span>
                <button type="button" class="icon-btn mini-btn" title="Copy folder path" aria-label="Copy folder path" onclick={() => void copyVal(session.cwd, 'path')}>
                  <Icon name="copy" size={12} />
                </button>
              </div>
              <div class="inline-actions">
                <button type="button" class="btn small ghost" onclick={() => openFile.openDir(session.cwd)}>
                  <Icon name="folder" size={12} /> Files
                </button>
                <button type="button" class="btn small ghost" onclick={() => openInIde(session.cwd)}>
                  <Icon name="ide" size={12} /> IDE
                </button>
              </div>
            </dd>
          {/if}
        </dl>

        {#if canEdit && session.kind === 'agent'}
          <div class="quick-actions">
            <button type="button" class="btn small" onclick={() => void ws.requestRestart(session.id)}>
              <Icon name="refresh" size={12} /> Restart
            </button>
            <button type="button" class="btn small ghost" onclick={() => void archiveCurrent()}>
              <Icon name="archive" size={12} /> Archive
            </button>
          </div>
        {/if}
      </section>

      {#if session.kind === 'agent'}
        <section class="info-card">
          <div class="section-head">
            <span class="section-title">Additional folders</span>
            <button type="button" class="icon-btn mini-btn" title="Add folder…" aria-label="Add folder" onclick={() => (folderPickerOpen = true)}>
              <Icon name="plus" size={12} />
            </button>
          </div>
          {#if extraDirs.length > 0}
            <ul class="dir-list">
              {#each extraDirs as dir (dir)}
                <li class="dir-row">
                  <span class="dir-path mono" dir="ltr" title={dir}>{dir}</span>
                  <button type="button" class="icon-btn mini-btn" title="Open in Files" aria-label="Open {dir} in Files" onclick={() => openFile.openDir(dir)}>
                    <Icon name="folder" size={12} />
                  </button>
                  <button type="button" class="icon-btn mini-btn" title="Copy path" aria-label="Copy {dir}" onclick={() => void copyVal(dir, 'path')}>
                    <Icon name="copy" size={12} />
                  </button>
                  <button type="button" class="icon-btn mini-btn dir-remove" title="Remove {dir} (restarts the session)" aria-label="Remove {dir} (restarts the session)" onclick={() => removeDir(dir)}>
                    <Icon name="x" size={12} />
                  </button>
                </li>
              {/each}
            </ul>
          {:else}
            <p class="dim empty-note">No extra folders.</p>
          {/if}
          <p class="hint">Adding or removing a folder restarts the session.</p>
        </section>
      {/if}

      <section class="info-card">
        <div class="section-head">
          <span class="section-title">Issue</span>
        </div>
        {#if attachedIssue}
          <div class="issue-head">
            {#if isHttpUrl(attachedIssue.url)}
              <a class="issue-key" href={attachedIssue.url} target="_blank" rel="noopener noreferrer" title="Open in browser">
                {attachedIssue.key}
                <Icon name="external" size={12} />
              </a>
            {:else}
              <span class="issue-key plain">{attachedIssue.key}</span>
            {/if}
            {#if attachedIssue.status}
              <Badge tone="neutral" label={attachedIssue.status} />
            {/if}
          </div>
          <div class="issue-summary">{attachedIssue.summary}</div>
          <div class="issue-actions">
            <button type="button" class="btn small" onclick={() => (attachOpen = true)}>Change…</button>
            <button type="button" class="btn small ghost" onclick={detach}>Detach</button>
          </div>
        {:else}
          <div class="no-issue dim">
            <p>No issue attached.</p>
            <button type="button" class="btn small" onclick={() => (attachOpen = true)}>Attach issue…</button>
          </div>
        {/if}
      </section>
    {/if}

    {#if workspace}
      <section class="info-card">
        <div class="section-head">
          <span class="section-title">Workspace</span>
          <Badge tone="neutral" label={ws.myRole} />
        </div>
        <dl class="kv-grid">
          <dt>Name</dt>
          <dd class="ws-name">{workspace.name}</dd>

          {#if workspace.root_path}
            <dt>Root</dt>
            <dd class="val-stack">
              <div class="val-copy">
                <span class="mono ellipsis" dir="ltr" title={workspace.root_path}>{workspace.root_path}</span>
                <button type="button" class="icon-btn mini-btn" title="Copy workspace path" aria-label="Copy workspace path" onclick={() => void copyVal(workspace.root_path, 'workspace path')}>
                  <Icon name="copy" size={12} />
                </button>
              </div>
              <div class="inline-actions">
                <button type="button" class="btn small ghost" onclick={() => openFile.openDir(workspace.root_path)}>
                  <Icon name="folder" size={12} /> Files
                </button>
                <button type="button" class="btn small ghost" onclick={() => openInIde(workspace.root_path)}>
                  <Icon name="ide" size={12} /> IDE
                </button>
              </div>
            </dd>
          {/if}

          <dt>Sessions</dt>
          <dd>{activeAgentCount} active{workingAgentCount > 0 ? ` · ${workingAgentCount} working` : ''}</dd>

          <dt>Default agent</dt>
          <dd>
            <select aria-label="Default agent" class="ws-select" value={wsDefaultAgent} onchange={onDefaultAgentChange} disabled={!canAdmin} title={canAdmin ? undefined : 'Workspace admins can edit this'}>
              <option value="">Global default ({defaultAgentProvider()})</option>
              {#each providers as p (p)}
                <option value={p}>{p}</option>
              {/each}
            </select>
          </dd>
        </dl>
        <p class="hint">Agent used for new sessions &amp; channel replies in this workspace.{#if !canAdmin} Workspace admins can edit this.{/if}</p>
      </section>
    {/if}
  </div>
{/if}

{#if attachOpen && session}
  <LazyMount lazy={AttachIssueView} what="the issue picker" quiet onerror={() => (attachOpen = false)} props={{ sessionId: session.id, onclose: () => (attachOpen = false) }} />
{/if}

{#if folderPickerOpen && session}
  <FolderPicker
    title="Add folder"
    start={session.cwd}
    onpick={(path) => addDir(path)}
    onclose={() => (folderPickerOpen = false)}
  />
{/if}

<style>
  .info {
    padding: 10px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .info-card {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 10px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .section-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
  }
  .section-title {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--text-dim);
  }
  .status-pill {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text-dim);
  }
  .st-dot {
    inline-size: 7px;
    block-size: 7px;
    border-radius: 50%;
    background: var(--status-idle);
  }
  .st-working .st-dot { background: var(--status-working); }
  .st-needs-you .st-dot { background: var(--status-warn); }
  .st-ended .st-dot, .st-stopped .st-dot, .st-suspended .st-dot { background: var(--status-exited); }
  .title-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
  }
  .session-title {
    flex: 1;
    min-inline-size: 0;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .title-input {
    flex: 1;
    min-inline-size: 0;
    block-size: 26px;
    font-size: var(--fs-s);
  }
  .kv-grid {
    display: grid;
    grid-template-columns: minmax(76px, auto) 1fr;
    gap: 6px 8px;
    margin: 0;
    font-size: var(--fs-s);
    align-items: baseline;
  }
  .kv-grid dt {
    color: var(--text-dim);
    font-size: var(--fs-xs);
    white-space: nowrap;
  }
  .kv-grid dd {
    margin: 0;
    min-inline-size: 0;
    overflow-wrap: anywhere;
    color: var(--text);
  }
  .ws-name { font-weight: 600; }
  .val-flex { display: inline-flex; align-items: center; flex-wrap: wrap; gap: 6px; }
  .val-copy { display: flex; align-items: center; gap: 4px; min-inline-size: 0; }
  .val-stack { display: flex; flex-direction: column; gap: 4px; min-inline-size: 0; }
  .inline-actions { display: flex; flex-wrap: wrap; gap: 4px; }
  .quick-actions {
    display: flex;
    gap: 6px;
    padding-block-start: 6px;
    border-block-start: 1px solid var(--separator);
  }
  .mini-btn { flex-shrink: 0; inline-size: 22px; block-size: 22px; }
  .ellipsis { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; flex: 1; min-inline-size: 0; }
  .ws-select {
    inline-size: 100%;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font-size: var(--fs-xs);
    padding-block: 4px;
    padding-inline: 6px;
  }
  .ws-select:focus {
    outline: none;
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .hint { margin: 0; font-size: var(--fs-xs); line-height: 1.4; color: var(--text-dim); }
  .empty-note { margin: 0; font-size: var(--fs-xs); }
  .issue-head { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
  .issue-key {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--accent-text);
    text-decoration: none;
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  a.issue-key:hover { text-decoration: underline; }
  .issue-key.plain { color: var(--text); }
  .issue-summary { font-size: var(--fs-s); line-height: 1.45; color: var(--text); }
  .issue-actions { display: flex; gap: 6px; }
  .no-issue { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
  .no-issue p { margin: 0; font-size: var(--fs-xs); }
  .dir-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 4px; }
  .dir-row { display: flex; align-items: center; gap: 2px; min-inline-size: 0; }
  .dir-path {
    flex: 1;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text);
  }
  .dir-remove:hover { color: var(--danger); background: var(--danger-soft); }
  @media (pointer: coarse) {
    .mini-btn { min-inline-size: var(--hit-min); min-block-size: var(--hit-min); }
  }
</style>
