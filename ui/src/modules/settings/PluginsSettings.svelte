<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  import { getDateTimeFormat } from '../../lib/intlCache';
  const PLUG_DATE_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric' });
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { sectionLabel } from './sections';
  import SectionIntro from './SectionIntro.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  // Runtime custom-plugins management (root). Install from a local path or git
  // URL, enable/disable (starts/stops the helper process), remove. Access for non-root
  // users is granted per-plugin in Settings → Users.
  import { onDestroy, onMount } from 'svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { api } from '../../lib/api/client';
  import type { PluginInstallPreview, PluginInstallRequest } from '../../lib/api/types';
  import { toasts } from '../../lib/toast.svelte';
  import { plugins, type PluginRecord } from '../../lib/stores/plugins.svelte';
  import Icon, { asIcon } from '../../lib/components/Icon.svelte';
  import FolderPicker from '../../lib/components/FolderPicker.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import { formatSeconds } from '../../lib/metric-format';
  import { loadErrorText } from '../../lib/loadError';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import PluginLogDrawer from './PluginLogDrawer.svelte';

  type PluginAdminRow = PluginRecord & {
    pid?: number | null;
    started_at?: string | null;
    uptime_secs?: number | null;
    restart_count?: number;
    health_status?: 'running' | 'stopped' | 'error' | 'disabled';
  };

  let list = $state.raw<PluginAdminRow[]>([]);
  let loading = $state(true);
  let loadError = $state('');
  let source = $state('');
  // Which action is in flight: 'install', or a plugin slug (toggle/remove).
  let busy = $state<string | null>(null);
  // Install failures stay inline under the field (with the daemon's reason),
  // since the fix is usually editing the source.
  let installError = $state('');
  // Local-folder picker for the plugin source (daemon-host filesystem).
  let pickerOpen = $state(false);
  let sourceEl = $state<HTMLInputElement | null>(null);

  let alive = true;
  let loadSeq = 0;
  let retryTimer: ReturnType<typeof setTimeout> | null = null;
  onDestroy(() => {
    alive = false;
    loadSeq++;
    if (retryTimer) {
      clearTimeout(retryTimer);
      retryTimer = null;
    }
  });

  /** `quiet`: no loading state, and a failed read keeps the list. */
  async function load({ quiet = false, attempt = 0, seq = ++loadSeq } = {}): Promise<void> {
    if (!alive) return;
    if (!quiet) loading = true;
    try {
      const rows = await api.get<PluginAdminRow[]>('/plugin-admin');
      if (!alive || seq !== loadSeq) return;
      list = rows;
      loadError = '';
    } catch (e) {
      if (!alive || seq !== loadSeq) return;
      // The daemon can be briefly unreachable right after an app update (it
      // restarts), which surfaces as a fetch "Load failed". Retry once on a fresh
      // connection before showing an error.
      if (attempt < 1) {
        await new Promise<void>((resolve) => {
          retryTimer = setTimeout(() => {
            retryTimer = null;
            resolve();
          }, 600);
        });
        if (!alive || seq !== loadSeq) return;
        return load({ quiet, attempt: attempt + 1, seq });
      }
      if (!quiet) loadError = loadErrorText(e);
    } finally {
      if (alive && seq === loadSeq) loading = false;
    }
  }
  onMount(() => void load());
  // Another admin (or window) changed a plugin, or a helper exited by itself.
  // Under an action here the list is read when that action ends.
  useResourceSync({ kinds: ['plugin'], refetch: () => (busy === null ? load({ quiet: !loading }) : undefined) });

  function errText(e: unknown): string {
    return loadErrorText(e);
  }

  /** Enabled but its service is down (failed to start, or exited). */
  function stopped(p: PluginRecord): boolean {
    return p.enabled && p.running === false;
  }

  /** Restart a running/enabled plugin's helper process in place (E-20). */
  async function restartHelper(p: PluginAdminRow): Promise<void> {
    if (busy !== null) return;
    busy = p.slug;
    try {
      const updated = await api.post<PluginAdminRow>(`/plugins/${encodeURIComponent(p.slug)}/restart`);
      // A refresh started before the restart finished can still carry the old PID.
      loadSeq++;
      loading = false;
      list = list.map((row) => (row.slug === p.slug ? { ...row, ...updated } : row));
      toasts.success(`Restarted ${p.name}`);
      await plugins.load();
    } catch (e) {
      toasts.error(`Couldn’t restart ${p.name}`, errText(e));
      await load();
    } finally {
      busy = null;
    }
  }

  function healthBadge(p: PluginAdminRow): { tone: 'success' | 'warning' | 'danger' | 'neutral'; label: string } {
    if (p.health_status === 'error') return { tone: 'danger', label: 'Error' };
    if (p.health_status === 'stopped' || stopped(p)) return { tone: 'warning', label: 'Enabled · not running' };
    if (p.health_status === 'running' || (p.enabled && p.running)) return { tone: 'success', label: 'Running' };
    return { tone: p.enabled ? 'success' : 'neutral', label: p.enabled ? 'Enabled' : 'Disabled' };
  }

  /** Start an enabled plugin's stopped service again (re-runs enable). */
  async function startAgain(p: PluginRecord): Promise<void> {
    if (busy || !alive) return;
    busy = p.slug;
    try {
      await api.post(`/plugin-admin/${encodeURIComponent(p.slug)}/enable`);
      if (alive) toasts.success(`${p.name} is running again`);
      await Promise.all([load(), plugins.load()]);
    } catch (e) {
      if (alive) toasts.error(`Couldn’t start ${p.name}`, errText(e));
      await load();
    } finally {
      if (alive) busy = null;
    }
  }

  async function install(): Promise<void> {
    const src = source.trim();
    if (!src || busy) return;
    busy = 'preview';
    installError = '';
    try {
      const review = await api.post<PluginInstallPreview>('/plugin-admin/preview', { source: src });
      if (!alive || src !== source.trim()) return;
      const m = review.manifest;
      const replacing = review.installed_version !== null;
      const access = m.capabilities?.join(', ') ?? 'No capability limit declared';
      const details = [
        m.name + ' · ' + m.slug + ' · ' + (m.version || 'Unversioned'),
        src,
        replacing ? 'Replaces ' + (review.installed_version || 'an unversioned install') +
          (review.enabled ? ' and stops its running helper.' : '.') : 'No existing installation.',
        'Requested access — ' + (access || 'No host capabilities'),
        m.agent_tools ? 'Requests agent tools.' : 'Agent tools are off.',
        'Installed disabled. Enabling runs code as you and makes the page available to users with access. Only install sources you trust.',
      ];
      if (!(await confirmer.ask(details.join('\n\n'), {
        title: replacing ? 'Replace plugin?' : 'Install plugin?',
        confirmLabel: replacing ? 'Replace' : 'Install', danger: replacing,
      })) || !alive || src !== source.trim()) return;
      busy = 'install';
      await api.post('/plugin-admin/install', { source: src, expected_preview: review.preview_id } satisfies PluginInstallRequest);
      // UX #141: only clear the input if the user hasn't typed a new source meanwhile.
      if (source.trim() === src) source = '';
      toasts.success('Plugin installed', 'Enable it to start its helper process.');
      await Promise.all([load(), plugins.load()]);
    } catch (e) {
      if (source.trim() === src) installError = busy === 'preview'
        ? `Couldn’t verify the plugin or check for a previous installation. ${errText(e)}`
        : `Couldn’t install from “${src}”. ${errText(e)}`;
    } finally {
      busy = null;
    }
  }

  async function toggle(p: PluginRecord): Promise<void> {
    if (busy || !alive) return;
    // Enabling starts the plugin's helper process (its code runs as you) and
    // puts its UI in every user's sidebar — ask first. Disabling needs no ask.
    busy = p.slug;
    try {
      if (
        !p.enabled &&
        !(await confirmer.ask(
          `Enable “${p.name}”? Its helper process starts and runs with your permissions, and its page appears in every user’s sidebar.${p.exec.length ? ` Command: ${p.exec.join(' ')}.` : ''} Only enable plugins you trust.`,
          { title: 'Enable plugin?', confirmLabel: 'Enable plugin', danger: true },
        ))
      )
        return;
      if (!alive) return;
      await api.post(`/plugin-admin/${encodeURIComponent(p.slug)}/${p.enabled ? 'disable' : 'enable'}`);
      await Promise.all([load(), plugins.load()]);
    } catch (e) {
      if (alive) toasts.error(`Couldn’t ${p.enabled ? 'disable' : 'enable'} ${p.name}`, errText(e));
    } finally {
      if (alive) busy = null;
    }
  }

  async function remove(p: PluginRecord): Promise<void> {
    if (busy || !alive) return;
    busy = p.slug;
    try {
      if (
        !(await confirmer.ask(
          `Remove the plugin “${p.name}”? Its helper process stops and it leaves every user’s sidebar. Its files under ~/otto-plugins are kept, so you can install it again.`,
          { title: 'Remove plugin', confirmLabel: 'Remove', danger: true },
        ))
      )
        return;
      if (!alive) return;
      await api.del(`/plugin-admin/${encodeURIComponent(p.slug)}`);
      if (alive) toasts.success(`Removed ${p.name}`, `Its files are kept — install it again any time.`);
      await Promise.all([load(), plugins.load()]);
    } catch (e) {
      if (alive) toasts.error(`Couldn’t remove ${p.name}`, errText(e));
    } finally {
      if (alive) busy = null;
    }
  }

  function installedLabel(ts: string): string {
    const d = new Date(ts);
    return Number.isNaN(d.getTime()) ? '' : `Installed ${PLUG_DATE_FMT.format(d)}`;
  }
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('plugins')} subtitle="Helper processes installed at runtime, no rebuild">
    {#snippet actions()}
      {#if !loadError}
        <button
          class="icon-btn"
          onclick={() => void load()}
          disabled={loading || busy !== null}
          aria-label="Refresh plugins"
          title="Refresh plugin health and status"
        >
          <Icon name="refresh" size={14} />
        </button>
      {/if}
    {/snippet}
  </PageHeader>
  <PageBody width="readable">
  <SectionIntro>Install trusted plugins from a local folder or Git URL, then grant access under <strong>Settings → Users</strong>.</SectionIntro>

  <div class="install">
    <label class="sr-only" for="plugin-source">Plugin source</label>
    <input
      id="plugin-source"
      dir="ltr"
      class="input grow mono-in"
      bind:this={sourceEl}
      placeholder="~/otto-plugins/dora-metrics or https://github.com/org/plugin.git"
      bind:value={source}
      spellcheck="false"
      autocomplete="off"
      aria-invalid={installError ? 'true' : undefined}
      aria-describedby={installError ? 'plugin-install-err' : undefined}
      oninput={() => (installError = '')}
      onkeydown={(e) => e.key === 'Enter' && !isImeComposing(e) && void install()}
    />
    <button class="btn" onclick={() => (pickerOpen = true)} title="Browse for a local plugin folder on this Mac">
      <Icon name="folder" size={13} /> Browse…
    </button>
    <button
      class="btn primary"
      onclick={() => void install()}
      disabled={busy !== null || !source.trim()}
      title={source.trim() ? 'Install this plugin' : 'Enter a local path or a git URL first'}
    >
      {busy === 'preview' ? 'Checking…' : busy === 'install' ? 'Installing…' : 'Review plugin…'}
    </button>
  </div>
  {#if installError}<p class="field-err" id="plugin-install-err" use:announceShown={{ text: installError, assertive: true }}>{installError}</p>{/if}

  <LoadState what="plugins" {loading} error={loadError} empty={list.length === 0} rows={3} onretry={() => void load()}>
    {#snippet emptyView()}
      <EmptyState
        icon="box"
        title="No plugins installed"
        body="Plugins add pages to Otto without a rebuild — dashboards, internal tools, integrations. Paste a folder path or git URL above, or Browse…, to install one."
      />
    {/snippet}
    <div class="plist">
      {#each list as p (p.slug)}
        {@const hb = healthBadge(p)}
        <div class="prow" class:off={!p.enabled}>
          <span class="picon"><Icon name={asIcon(p.icon, 'box')} size={16} /></span>
          <div class="pmain">
            <div class="pname">
              <span class="name-text" title={p.name}>{p.name}</span>
              {#if p.version}<span class="chip version" dir="ltr" title="v{p.version}">v{p.version}</span>{/if}
              <StatusBadge variant="text" tone={hb.tone} label={hb.label} />
            </div>
            {#if p.pid != null || p.uptime_secs != null || (p.restart_count ?? 0) > 0}
              <div class="pmeta mono" dir="ltr" data-testid="plugin-runtime-meta">
                {#if p.pid != null}PID {p.pid}{/if}{#if p.pid != null && p.uptime_secs != null}{' · '}{/if}{#if p.uptime_secs != null}up {formatSeconds(p.uptime_secs)}{/if}{#if (p.restart_count ?? 0) > 0}{' · '}{p.restart_count} {p.restart_count === 1 ? 'restart' : 'restarts'}{/if}
              </div>
            {/if}
            {#if stopped(p)}
              <div class="pstopped" use:announceShown={`${p.name}: its service isn’t running${p.last_error ? ` — ${p.last_error}` : ''}.`}>
                Its service isn’t running{p.last_error ? ` — ${p.last_error}` : ''}. Its page loads, but nothing in it works until it starts.
              </div>
            {/if}
            {#if p.description}<div class="pdesc" title={p.description}>{p.description}</div>{/if}
            <div class="psrc mono" dir="ltr" title={p.source}>{p.slug} · {p.source}{#if installedLabel(p.installed_at)}{' · '}{installedLabel(p.installed_at)}{/if}</div>
          </div>
          <div class="pactions">
            {#if stopped(p)}
              <button class="btn small" onclick={() => void startAgain(p)} disabled={busy !== null}>
                {busy === p.slug ? 'Starting…' : 'Start again'}
              </button>
            {:else if p.enabled && p.exec.length > 0}
              <button class="btn small" onclick={() => void restartHelper(p)} disabled={busy !== null} title="Stop and respawn this plugin’s helper service" data-testid="plugin-restart-btn">
                {busy === p.slug ? 'Restarting…' : 'Restart helper'}
              </button>
            {/if}
            <button class="btn small" onclick={() => void toggle(p)} disabled={busy !== null}>
              {busy === p.slug ? 'Working…' : p.enabled ? 'Disable' : 'Enable'}
            </button>
            <button
              class="icon-btn danger-icon"
              onclick={() => void remove(p)}
              disabled={busy !== null}
              aria-label={`Remove ${p.name}`}
              title={`Remove ${p.name}`}
            >
              <Icon name="trash" size={14} />
            </button>
          </div>
          {#if p.exec.length > 0}
            <PluginLogDrawer slug={p.slug} name={p.name} />
          {/if}
          <details class="plugin-details">
            <summary>Plugin details</summary>
            <dl>
              <dt>Name</dt><dd>{p.name}</dd>
              <dt>Version</dt><dd dir="ltr">{p.version || 'Not specified'}</dd>
              <dt>Source</dt><dd class="mono" dir="ltr">{p.source}</dd>
              <dt>Identifier</dt><dd class="mono" dir="ltr">{p.slug}</dd>
              <dt>Command</dt><dd class="mono" dir="ltr">{p.exec.length ? p.exec.join(' ') : 'None (UI only)'}</dd>
              <dt>Health check</dt><dd class="mono" dir="ltr">{p.health || 'None'}</dd>
              <dt>UI directory</dt><dd class="mono" dir="ltr">{p.ui_dir || 'None'}</dd>
              {#if p.description}<dt>Description</dt><dd>{p.description}</dd>{/if}
            </dl>
          </details>
        </div>
      {/each}
    </div>
  </LoadState>
  </PageBody>
</div>

{#if pickerOpen}
  <FolderPicker
    title="Choose a local plugin folder"
    start="~/otto-plugins"
    onpick={(p) => {
      source = p;
      installError = '';
      pickerOpen = false;
      queueMicrotask(() => sourceEl?.focus());
    }}
    onclose={() => (pickerOpen = false)}
  />
{/if}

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
  .install {
    display: flex;
    gap: 8px;
    max-width: var(--settings-col);
    margin-bottom: 6px;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .mono-in {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .field-err {
    margin: 0 0 8px;
    max-width: var(--settings-col);
    font-size: var(--fs-s);
    color: var(--danger);
    overflow-wrap: anywhere;
  }
  .plist {
    margin-top: 14px;
    max-width: var(--settings-col);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    overflow: hidden;
  }
  .prow {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 12px;
    padding: 10px 14px;
    min-width: 0;
  }
  .prow + .prow {
    border-top: 1px solid var(--border);
  }
  .plugin-details {
    flex-basis: 100%;
    min-width: 0;
    font-size: var(--fs-s);
  }
  .plugin-details summary {
    cursor: pointer;
    color: var(--text-dim);
    padding-block: 8px;
  }
  .plugin-details dl { margin: 4px 0 0; }
  .plugin-details dt { color: var(--text-dim); margin-block-start: 8px; }
  .plugin-details dd { margin: 2px 0 0; overflow-wrap: anywhere; }
  .picon {
    flex-shrink: 0;
    display: grid;
    place-items: center;
    width: 32px;
    height: 32px;
    border-radius: var(--radius-m);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .prow.off .picon {
    opacity: var(--disabled-opacity);
  }
  .pmain {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .pname {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    min-width: 0;
    font-weight: 600;
  }
  .name-text {
    flex-basis: 100%;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .version {
    min-width: 0;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pstopped {
    font-size: var(--fs-xs);
    color: var(--warning);
    overflow-wrap: anywhere;
  }
  .pdesc,
  .psrc,
  .pmeta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .mono {
    font-family: var(--font-mono);
  }
  .pactions {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .danger-icon:hover:not(:disabled) {
    color: var(--danger);
  }
  @media (max-width: 640px) {
    .install {
      flex-wrap: wrap;
    }
    .install .input {
      flex-basis: 100%;
    }
  }
</style>
