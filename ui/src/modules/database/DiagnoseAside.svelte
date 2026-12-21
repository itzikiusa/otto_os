<script lang="ts">
  // "Diagnose with an agent": the workbench's Detail pane with the embedded
  // thread, mounted ONCE at the end of the Connections page's content row so
  // it works for DB tabs, SSH tabs and the empty hub alike. Inline while the
  // workbench keeps its room, a right sheet otherwise (full width on a phone),
  // with Esc, focus return and a backdrop from DetailPane. Before a thread exists the panel is the Threads start composer
  // (the embed's draft state) under the consent text: the person picks the
  // agent, model, effort and access, then starts it. With a thread, the
  // consent dialog offers to run the checks again in it. The user never
  // leaves the page; Detach moves the thread to Threads.
  // State + rules: diagnose.svelte.ts, diagnose-prompt.ts.
  import { announceShown } from '../../lib/announce.svelte';
  import { onDestroy } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { api } from '../../lib/api/client';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { loadRuntimeThreadView, openInThreads, type RuntimeEmbedDraft, type RuntimeHostCommands } from '../../lib/runtimeThreadPort';
  import { formatDateTime } from '../../lib/intlCache';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import type { Connection, RuntimeAccessMode, TestConnectionResp } from '../../lib/api/types';
  import { connDiagnose } from './diagnose.svelte';
  import { DIAGNOSE_SOURCE, diagnoseChecks, diagnoseConsent, originLabel } from './diagnose-prompt';

  interface Props {
    /** The page's edit permission rule: a handler when the viewer may edit. */
    editFor?: (c: Connection | null) => ((c: Connection) => void) | undefined;
  }
  let { editFor }: Props = $props();

  const ThreadView = lazyComponent(loadRuntimeThreadView);
  const a = $derived(connDiagnose.active);
  const outdated = $derived(connDiagnose.outdated);
  const consent = $derived(!outdated && connDiagnose.consent);
  const selected = $derived(a && ws.currentId === a.workspaceId ? connectionList.rows.find(c => c.id === a?.conn.id) : undefined);
  const onedit = $derived(a ? editFor?.(a.conn) : undefined);

  // "Test again" after the agent finished: the connection's own Test probe.
  let retest = $state.raw<{ ok: boolean; text: string } | null>(null);
  let retesting = $state(false);
  let retestSeq = 0;
  let destroyed = false;
  onDestroy(() => { destroyed = true; ++retestSeq; });
  $effect(() => {
    void a?.generation;
    void outdated;
    void a?.sessionId;
    ++retestSeq;
    retest = null;
    retesting = false;
  });
  async function testAgain(): Promise<void> {
    if (!a || retesting) return;
    if (!selected) return;
    const target = selected;
    const current = connectionList.captureRevision(target);
    const connId = target.id;
    const generation = a.generation;
    const sessionId = a.sessionId;
    const seq = ++retestSeq;
    retesting = true;
    try {
      const r = await api.post<TestConnectionResp>(`/connections/${encodeURIComponent(connId)}/test`, {});
      if (destroyed || !current() || seq !== retestSeq || a?.generation !== generation || a?.sessionId !== sessionId) return;
      if (outdated && !r.ok) {
        connDiagnose.request(target, r);
        return;
      }
      retest = { ok: r.ok, text: r.ok ? `Connected${r.latency_ms != null ? ` (${r.latency_ms} ms)` : ''}` : r.message };
    } catch (e) {
      if (destroyed || !current() || seq !== retestSeq || a?.generation !== generation || a?.sessionId !== sessionId) return;
      retest = { ok: false, text: loadErrorText(e) };
    } finally {
      if (!destroyed && seq === retestSeq) retesting = false;
    }
  }

  function detach(id: string): void {
    connDiagnose.close();
    openInThreads(id);
  }

  const hostCommands: RuntimeHostCommands = { newThread: (id) => void connDiagnose.newThread(id) };

  function confirmAccess(m: RuntimeAccessMode): Promise<boolean> {
    return m === 'full-access'
      ? Promise.resolve(true) // the chip asks for full access itself
      : confirmer.ask('The agent may then change files without asking you first, beyond the read-only checks. It still asks before other commands.', { title: 'Let the agent change files?', confirmLabel: 'Allow edits' });
  }

  // No thread yet: what the start composer starts (approval-required by default).
  const draft = $derived.by((): RuntimeEmbedDraft | undefined => {
    if (!a || a.sessionId || outdated) return undefined;
    const snapshot = a;
    const { conn } = snapshot;
    return {
      workspaceId: a.workspaceId,
      cwd: ws.workspaces.find((w) => w.id === a.workspaceId)?.root_path ?? null,
      title: `Diagnose ${conn.name}`,
      source: DIAGNOSE_SOURCE,
      origin: { kind: 'connection', id: conn.id, label: originLabel(conn.name) },
      defaultAccess: 'approval-required',
      confirmAccess,
      suggestions: [{ label: 'Start the diagnosis', prompt: () => connDiagnose.prompt(snapshot) }],
      placeholder: 'Or describe what you see…',
      lead: consentLead,
      transformFirstPrompt: (text) => `${connDiagnose.prompt(snapshot)}\n\nWhat I see: ${text}`,
      onstarted: (s) => connDiagnose.started(s, snapshot.generation),
    };
  });

  const phaseText = (p: string): string =>
    p === 'looking' ? 'Looking…' : p === 'running' ? 'Running' : p === 'finished' ? 'Finished' : p === 'failed' ? 'Failed' : '';
</script>

{#snippet consentLead()}
  {#if a}
    <div class="consent" data-testid="diagnose-consent">
      <p>{diagnoseConsent(a.conn)}</p>
      <details>
        <summary>Show the checks</summary>
        <ul class="checks">
          {#each diagnoseChecks(a.conn) as cmd (cmd)}<li><code class="mono">{cmd}</code></li>{/each}
        </ul>
      </details>
    </div>
  {/if}
{/snippet}

{#if consent}
  <Modal title="Diagnose {consent.conn.name} again" width={560} onclose={() => connDiagnose.cancel()}>
    <div class="consent" data-testid="diagnose-again">
      <p>{diagnoseConsent(consent.conn)}</p>
      {#if a?.changes.length}<p>{formatDateTime(a.at)} · Earlier evidence is outdated. Changed settings — {a.changes.join(', ')}.</p>{/if}
      <p class="again">The checks run in this connection’s diagnosis thread, beside what it found before.</p>
      <details>
        <summary>Show the checks</summary>
        <ul class="checks">
          {#each diagnoseChecks(consent.conn) as cmd (cmd)}<li><code class="mono">{cmd}</code></li>{/each}
        </ul>
      </details>
    </div>
    {#snippet footer()}
      <button class="btn" onclick={() => connDiagnose.cancel()}>Not now</button>
      <button class="btn primary" onclick={() => void connDiagnose.confirm()} data-testid="diagnose-start">Run the checks</button>
    {/snippet}
  </Modal>
{/if}

{#snippet diagFoot()}
  {#if a}
    <div class="diag-foot" data-testid="diagnose-after">
      <button class="btn small primary" onclick={() => void testAgain()} disabled={retesting}>
        <Icon name="refresh" size={12} />{retesting ? 'Testing…' : 'Test again'}
      </button>
      {#if onedit}
        {@const c = a.conn}
        <button class="btn small" onclick={() => onedit(c)}><Icon name="edit" size={12} />Edit connection</button>
      {/if}
      <!-- Always mounted while finished: the result line changes in place, so it is announced. -->
      <span class="retest" class:ok={retest?.ok} role="status">{retest?.text ?? ''}</span>
    </div>
  {/if}
{/snippet}

<DetailPane
  module="database"
  pane="diagnose"
  title={a ? `Diagnosing ${a.conn.name}` : 'Diagnose'}
  open={!!a && connDiagnose.shown}
  onclose={() => connDiagnose.close()}
  bind:maximized={connDiagnose.maximized}
  footer={!outdated && a?.phase === 'finished' ? diagFoot : undefined}
  testid="diagnose-aside"
>
  {#snippet action()}
    {#if a && phaseText(a.phase)}<span class="diag-phase {a.phase}">{phaseText(a.phase)}</span>{/if}
  {/snippet}
  {#if a}
    <div class="diag-body">
      {#if outdated}
        <div class="consent">
          <p>Evidence from {formatDateTime(a.at)} is outdated. The saved connection has changed or is unavailable.</p>
          {#if selected}
            <button class="btn small" onclick={() => void testAgain()} disabled={retesting}>{retesting ? 'Testing…' : 'Test current settings'}</button>
            {#if retest}<p use:announceShown={retest.text}>{retest.text}</p>{/if}
          {/if}
        </div>
      {:else if a.phase === 'failed'}
        <LoadState what="the diagnosis" errorTitle="Couldn’t run the diagnosis" error={a.error ?? 'Unknown error'} empty onretry={() => void connDiagnose.retry()} variant="panel" />
      {:else if a.phase === 'looking'}
        <LoadState what="the diagnosis thread" loading empty variant="panel" />
      {:else if ThreadView.error}
        <LoadState what="the thread" error={ThreadView.error} empty onretry={() => ThreadView.retry()} variant="panel" />
      {:else if ThreadView.component}
        <ThreadView.component
          sessionId={a.sessionId}
          workspaceId={a.workspaceId}
          {draft}
          compact
          {hostCommands}
          onstatus={(st) => connDiagnose.status(st)}
          onmaximize={() => (connDiagnose.maximized = !connDiagnose.maximized)}
          ondetach={detach}
        />
      {:else}
        <LoadState what="the thread" loading empty variant="panel" />
      {/if}
    </div>
  {/if}
</DetailPane>

<style>
  .consent p {
    margin: 0 0 10px;
    line-height: 1.5;
  }
  .consent .again {
    color: var(--text-dim);
  }
  .consent summary {
    cursor: pointer;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .checks {
    margin: 6px 0 0;
    padding-inline-start: 18px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .checks code {
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
  }
  .diag-phase {
    flex: none;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .diag-phase.failed {
    color: var(--danger);
  }
  .diag-phase.finished {
    color: var(--success);
  }
  .diag-body {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .diag-body > :global(*) {
    flex: 1;
    min-height: 0;
  }
  .diag-foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding-block: 6px;
    min-width: 0;
  }
  .retest {
    font-size: var(--fs-s);
    color: var(--danger);
    overflow-wrap: anywhere;
  }
  .retest.ok {
    color: var(--success);
  }
</style>
