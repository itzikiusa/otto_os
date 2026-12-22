<script lang="ts">
  import { keyAt } from '../../lib/eachKeys';
  import { onDestroy, untrack } from 'svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { NO_WORKSPACE } from '../../lib/labels';
  import { plural } from '../../lib/plural';
  import { sectionLabel } from './sections';
  import PageBody from '../../lib/components/PageBody.svelte';
  // Settings → Language Servers: shows LSP server availability and lets users
  // install missing servers via a spawned shell session.
  import { api } from '../../lib/api/client';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import type { LspCapabilities, LspServerStatus } from '../../lib/api/types';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import SectionIntro from './SectionIntro.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import { loadErrorText } from '../../lib/loadError';
  import type { Session } from '../../lib/api/types';
  import { usePagePoll } from '../../lib/pagePoll.svelte';

  // ── State ──────────────────────────────────────────────────────────────────

  let caps: LspCapabilities | null = $state(null);
  let loading = $state(true);
  let error = $state('');
  let installing: Set<string> = $state(new Set());
  let checking = $state('');
  let checkingError = $state('');
  let loadSeq = 0;
  let destroyed = false;
  onDestroy(() => {
    destroyed = true;
    loadSeq++;
  });
  async function recheck(lang: string): Promise<void> {
    if (checking || loading) return;
    const seq = ++loadSeq;
    checking = lang;
    checkingError = '';
    try {
      const inventory = await api.get<LspCapabilities>('/lsp/capabilities');
      if (destroyed || seq !== loadSeq) return;
      const row = inventory.servers.find(server => server.lang === lang);
      if (caps && row) caps.servers = caps.servers.map(server => server.lang === lang ? row : server);
      else checkingError = 'Language no longer listed. Refresh the inventory.';
    } catch (e) {
      if (!destroyed && seq === loadSeq) checkingError = `Couldn’t check ${langLabel(lang)}. ${loadErrorText(e)}`;
    } finally {
      if (!destroyed && seq === loadSeq) checking = '';
    }
  }

  let installingAll = $state(false);

  // ── Load ───────────────────────────────────────────────────────────────────

  $effect(() => {
    untrack(() => void load());
  });
  // Servers are installed in a terminal, which tells nobody. The daemon
  // answers from the detection it repeats at most once a minute.
  usePagePoll(() => load(true), 30_000);

  /** `background`: no loading state, and a failed read keeps the list. */
  async function load(background = false): Promise<boolean> {
    const quiet = background && !loading;
    if (quiet && checking) return true;
    const seq = ++loadSeq;
    if (!quiet) {
      loading = true;
      checking = '';
      checkingError = '';
      error = '';
    }
    try {
      const next = await api.get<LspCapabilities>('/lsp/capabilities');
      if (destroyed || seq !== loadSeq) return true;
      caps = next;
      error = '';
      return true;
    } catch (e) {
      if (!quiet && !destroyed && seq === loadSeq) error = loadErrorText(e);
      return false;
    } finally {
      if (!destroyed && seq === loadSeq) loading = false;
    }
  }

  // ── Install helpers ────────────────────────────────────────────────────────

  const wsId = $derived(ws.currentId);

  async function installLang(lang: string, command: string): Promise<void> {
    const targetWs = wsId;
    if (!targetWs) { toasts.error("Couldn’t start the install", `${NO_WORKSPACE}.`); return; }
    if (installing.has(lang) || installingAll) return;
    // It installs software on this Mac: say exactly what runs first.
    const ok = await confirmer.ask(
      `Run “${command}” in a new terminal session? It installs the ${langLabel(lang)} language server on this Mac.`,
      { title: `Install ${langLabel(lang)} server`, confirmLabel: 'Install', danger: false },
    );
    if (!ok || destroyed || wsId !== targetWs || installing.has(lang) || installingAll) return;
    installing = new Set(installing).add(lang);
    try {
      const session = await api.post<Session>(`/workspaces/${encodeURIComponent(targetWs)}/lsp/install`, { langs: [lang] });
      if (destroyed || wsId !== targetWs) return;
      ws.addSession(session); // navigates to the install session
      toasts.info(`Installing the ${langLabel(lang)} server`, 'Follow it in the terminal session, then Refresh here.');
    } catch (e) {
      if (!destroyed) toasts.error("Couldn’t start the install", loadErrorText(e));
    } finally {
      if (!destroyed) {
        const nextInst = new Set(installing);
        nextInst.delete(lang);
        installing = nextInst;
      }
    }
  }

  async function installAll(): Promise<void> {
    const targetWs = wsId;
    if (!targetWs) { toasts.error("Couldn’t start the install", `${NO_WORKSPACE}.`); return; }
    if (installingAll) return;
    const cmds = missingWithInstall.map((s) => s.install_command).join('\n');
    const ok = await confirmer.ask(
      `Run these in a new terminal session to install ${plural(missingWithInstall.length, 'missing language server')} on this Mac?\n\n${cmds}`,
      { title: 'Install missing servers', confirmLabel: 'Install', danger: false },
    );
    if (!ok || destroyed || wsId !== targetWs || installingAll) return;
    installingAll = true;
    try {
      const session = await api.post<Session>(`/workspaces/${encodeURIComponent(targetWs)}/lsp/install`, {});
      if (destroyed || wsId !== targetWs) return;
      ws.addSession(session); // navigates to the install session
      toasts.info('Installing the missing servers', 'Follow it in the terminal session, then Refresh here.');
    } catch (e) {
      if (!destroyed) toasts.error("Couldn’t start the install", loadErrorText(e));
    } finally {
      if (!destroyed) installingAll = false;
    }
  }

  // ── Derived ────────────────────────────────────────────────────────────────

  const missingWithInstall = $derived(
    (caps as LspCapabilities | null)?.servers.filter((s: LspServerStatus) => !s.available && s.install_command) ?? [],
  );
  const installLabel = $derived(installingAll ? 'Starting…' : `Install missing (${missingWithInstall.length})…`);

  // Language display names
  const LANG_LABELS: Record<string, string> = {
    go: 'Go',
    svelte: 'Svelte',
    vue: 'Vue',
    angular: 'Angular',
    kotlin: 'Kotlin',
    shell: 'Shell',
    eslint: 'ESLint',
    swift: 'Swift',
    dart: 'Dart',
    zig: 'Zig',
    cpp: 'C / C++',
    csharp: 'C#',
    python: 'Python',
    typescript: 'TypeScript',
    javascript: 'JavaScript',
    rust: 'Rust',
    json: 'JSON',
    html: 'HTML',
    css: 'CSS',
    markdown: 'Markdown',
    java: 'Java',
    typescriptreact: 'TypeScript (React)',
    javascriptreact: 'JavaScript (React)',
    scss: 'SCSS',
  };

  function langLabel(lang: string): string {
    return LANG_LABELS[lang] ?? lang;
  }

  async function copyCmd(cmd: string): Promise<void> {
    try {
      await copyTextOrThrow(cmd);
      toasts.success('Install command copied');
    } catch {
      toasts.error("Couldn’t copy", 'Select the command and copy it manually.');
    }
  }
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('language-servers')} subtitle="Code intelligence for Otto’s editors"
    more={viewport.isPhone && !error && missingWithInstall.length ? () => [
      { label: installLabel, icon: 'download', disabled: installingAll, action: () => void installAll() },
    ] : undefined}>
    {#snippet actions()}
      {#if !error}
      <button class="btn small" data-icon="refresh" aria-label="Refresh" title="Refresh" disabled={loading || !!checking} onclick={() => void load()}>
        <Icon name="refresh" size={13} /> <span class="ph-action-label">{loading ? 'Checking…' : 'Refresh'}</span>
      </button>
      {/if}
      {#if !viewport.isPhone && !error && missingWithInstall.length > 0}
        <button class="btn small primary" disabled={installingAll} onclick={installAll}>
          {installLabel}
        </button>
      {/if}
    {/snippet}
  </PageHeader>
  <PageBody width="readable" onrefresh={loading || checking ? undefined : load}>
  <SectionIntro>Otto finds language servers for editor completion and navigation on the daemon’s shell PATH.</SectionIntro>

  {#if checkingError}<p class="dim" use:announceShown={checkingError}>{checkingError}</p>{/if}
  <LoadState what="language servers" {loading} {error} empty={!caps || caps.servers.length === 0} onretry={() => void load()} rows={5}>
    {#snippet emptyView()}
      <EmptyState icon="function" title="No language servers configured" body="This daemon doesn’t list any supported languages." />
    {/snippet}
    {#if caps}
      <div class="table-wrap card">
        <table class="ls-table">
          <thead>
            <tr>
              <th>Language</th>
              <th>Status</th>
              <th>Server</th>
              <th><span class="sr-only">Actions</span></th>
            </tr>
          </thead>
          <tbody>
            {#each caps.servers as server, si (keyAt(server.lang, si))}
              <tr>
                <td class="lang-name">{langLabel(server.lang)}</td>
                <td>
                  {#if server.available}
                    <span class="chip ok"><Icon name="check" size={12} /> Installed</span>
                  {:else}
                    <span class="chip">Not installed</span>
                  {/if}
                </td>
                <td class="cmd-cell">
                  {#if server.available}
                    <span class="mono path" title={server.command}>{server.command}</span>
                  {:else if server.install_command}
                    <button class="mono path copy" title="Copy: {server.install_command}" onclick={() => void copyCmd(server.install_command ?? '')}>
                      {server.install_command}
                    </button>
                  {:else if server.lang === 'zig'}
                    <span class="mono path dim" title="Install ZLS via IDE → Toolchains & SDKs to match your selected Zig SDK">zls · install via IDE → Toolchains &amp; SDKs</span>
                  {:else}
                    <span class="mono path dim" title={server.command}>{server.command} · install it yourself</span>
                  {/if}
                </td>
                <td class="action-cell">
                  {#if !server.available}
                    <button class="btn small ghost" disabled={!!checking || loading} aria-label={`Recheck ${langLabel(server.lang)}`} onclick={() => void recheck(server.lang)}>
                      {checking === server.lang ? 'Checking…' : 'Recheck'}
                    </button>
                  {/if}
                  {#if !server.available && server.install_command}
                    <button
                      class="btn small"
                      aria-label={`Install ${langLabel(server.lang)} server`}
                      disabled={installing.has(server.lang)}
                      onclick={() => installLang(server.lang, server.install_command ?? '')}
                    >
                      {installing.has(server.lang) ? 'Starting…' : 'Install…'}
                    </button>
                  {/if}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  </LoadState>
  </PageBody>
</div>

<style>
  /* Section chrome: shared PageHeader bar + scrolling PageBody. */
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
    white-space: nowrap;
  }
  /* Keep each action next to its language even beside two navigation rails. */
  .table-wrap {
    container-type: inline-size;
    max-width: var(--settings-col);
  }
  .ls-table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-m);
    table-layout: fixed;
  }
  .ls-table th {
    position: sticky;
    top: 0;
    text-align: start;
    padding: 8px 12px;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--text-dim);
    background: var(--surface);
    border-bottom: 1px solid var(--border);
  }
  .ls-table th:nth-child(1) {
    width: 128px;
  }
  .ls-table th:nth-child(2) {
    width: 118px;
  }
  .ls-table th:nth-child(4) {
    width: 172px;
  }
  .ls-table td {
    height: 32px;
    padding: 4px 12px;
    border-bottom: 1px solid var(--border);
    vertical-align: middle;
  }
  .ls-table tr:last-child td {
    border-bottom: none;
  }
  .ls-table tbody tr:hover td {
    background: var(--hover);
  }
  .lang-name {
    font-weight: 500;
    color: var(--text);
    white-space: nowrap;
  }
  .cmd-cell {
    min-width: 0;
  }
  .path {
    display: block;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-s);
    color: var(--text-dim);
    direction: ltr;
  }
  .copy {
    border: none;
    background: none;
    padding: 0;
    text-align: start;
    cursor: copy;
  }
  .copy:hover {
    color: var(--text);
  }
  .action-cell {
    white-space: nowrap;
    text-align: end;
  }
  @container (max-width: 640px) {
    .ls-table, .ls-table tbody { display: block; }
    .ls-table thead {
      position: absolute;
      inline-size: 1px;
      block-size: 1px;
      overflow: hidden;
      clip-path: inset(50%);
    }
    .ls-table tbody tr {
      display: grid;
      grid-template-columns: minmax(0, 1fr) auto;
      align-items: center;
      gap: var(--sp-2) var(--sp-3);
      padding: var(--sp-4);
    }
    .ls-table tbody tr + tr { border-block-start: 1px solid var(--border); }
    .ls-table td { padding: 0; height: auto; border: 0; }
    .cmd-cell, .action-cell { grid-column: 1 / -1; }
    .lang-name, .path { overflow-wrap: anywhere; white-space: normal; }
    .action-cell { display: flex; gap: var(--sp-2); }
    .action-cell:not(:has(button)) { display: none; }
    .action-cell button { flex: 1; min-block-size: 44px; }
    .copy {
      min-block-size: 44px;
      color: var(--accent-text);
    }
  }
</style>
