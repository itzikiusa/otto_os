<script lang="ts">
  // Container Terminal tab: spawns an Otto PTY session running `docker exec -it`
  // via `POST /containers/{id}/exec` and embeds `<LazyTerminal preferDom>`
  // inline. Tears down the PTY session automatically on unmount or container switch.
  import { untrack } from 'svelte';
  import LazyTerminal from '../../lib/components/LazyTerminal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { ApiError, api } from '../../lib/api/client';
  import { containersApi } from '../../lib/api/containers';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { NO_WORKSPACE } from '../../lib/labels';
  import { loadErrorText } from '../../lib/loadError';
  import type { SessionStatus } from '../../lib/api/types';
  import { parseCommandArgs } from './containers-util';

  interface Props {
    containerId: string;
    contextKey: string;
    containerName: string;
    running: boolean;
    dockerCliAvailable: boolean;
  }
  let { contextKey, containerId, containerName, running, dockerCliAvailable }: Props = $props();

  let sessionId = $state<string | null>(null);
  let status = $state.raw<SessionStatus | null>(null);
  let opening = $state(false);
  let closing = $state(false);
  let error = $state('');
  let closeError = $state('');
  let customCommand = $state('');
  let openSeq = 0;

  async function openShell(target?: string): Promise<void> {
    if (!running || opening) return;
    const wsId = ws.currentId;
    if (!wsId) {
      error = `${NO_WORKSPACE} — the terminal session attaches to the active workspace.`;
      return;
    }
    const seq = ++openSeq;
    opening = true;
    error = '';
    try {
      const parsedCmd = parseCommandArgs(customCommand);
      const session = await containersApi.exec(containerId, {
        workspace_id: wsId,
        command: parsedCmd.length === 1 && ['sh', 'bash', 'zsh'].includes(parsedCmd[0])
          ? [parsedCmd[0], '-c', 'echo "Shell PID $$"; exec "$0" -i', parsedCmd[0]]
          : parsedCmd.length > 0 ? parsedCmd : null,
      }, target);
      if (seq !== openSeq) {
        void api.del(`/sessions/${encodeURIComponent(session.id)}`).catch(() => {});
        return;
      }
      sessionId = session.id;
    } catch (e) {
      if (seq === openSeq) error = loadErrorText(e);
    } finally {
      if (seq === openSeq) opening = false;
    }
  }

  async function closeShell(silent = false): Promise<boolean> {
    const id = sessionId;
    if (!id) return true;
    const seq = openSeq;
    if (silent) {
      sessionId = null;
      status = null;
      closing = false;
      closeError = '';
      void api.del(`/sessions/${encodeURIComponent(id)}`).catch(() => {});
      return true;
    }
    if (closing) return false;
    closing = true;
    closeError = '';
    try {
      await api.del(`/sessions/${encodeURIComponent(id)}`);
      if (seq === openSeq && sessionId === id) {
        sessionId = null;
        status = null;
      }
      return true;
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) {
        if (seq === openSeq && sessionId === id) {
          sessionId = null;
          status = null;
        }
        return true;
      }
      if (seq === openSeq && sessionId === id) {
        closeError = loadErrorText(e);
      }
      return false;
    } finally {
      if (seq === openSeq) closing = false;
    }
  }

  $effect(() => {
    void containerId;
    untrack(() => {
      opening = false;
      closing = false;
      error = '';
      closeError = '';
      customCommand = '';
    });
    return () => {
      openSeq += 1;
      untrack(() => void closeShell(true));
    };
  });
</script>

<div class="ct-exec">
  {#if !running}
    <div class="ct-exec-note">
      <Icon name="info" size={14} />
      <span>Start <strong>{containerName}</strong> to open an interactive shell inside it.</span>
    </div>
  {:else if !dockerCliAvailable}
    <div class="ct-exec-note">
      <Icon name="warning" size={14} />
      <span>The <code dir="ltr">docker</code> CLI isn’t on PATH, so interactive exec sessions aren’t available yet.</span>
    </div>
  {:else if sessionId}
    <div class="ct-exec-bar">
      <span class="ct-exec-title" dir="ltr" title={`Container ${containerId} · PTY ${sessionId}`}>{containerName} · {containerId.slice(0, 12)} · {parseCommandArgs(customCommand)[0] || 'bash / sh'} · {sessionId.slice(0, 10)}</span>
      {#if status}
        <span class="ct-exec-status">{status}</span>
      {/if}
      <span class="ct-exec-spacer"></span>
      <button type="button" class="btn small" disabled={closing} onclick={() => void closeShell()}>
        {closing ? 'Closing shell…' : 'Close shell'}
      </button>
    </div>
    {#if closeError}
      <div class="ct-exec-close-err">
        <LoadState
          variant="compact"
          what="container shell teardown"
          error={closeError}
          onretry={() => void closeShell()}
        />
      </div>
    {/if}
    <div class="ct-exec-term">
      {#key sessionId}
        <LazyTerminal
          {sessionId}
          preferDom
          autoFocus
          restartable
          onrestart={() => {
            void closeShell().then((closed) => {
              if (closed) void openShell(contextKey);
            });
          }}
          onstatus={(s) => (status = s)}
        />
      {/key}
    </div>
  {:else}
    <div class="ct-exec-launch">
      <p class="ct-exec-desc">
        Opens an Otto terminal session running <code dir="ltr">docker exec -it {containerName}</code>
        (defaults to <code dir="ltr">bash</code> when installed, otherwise <code dir="ltr">sh</code>).
      </p>

      <div class="field">
        <label for="ct-exec-shell">Shell process</label>
        <select class="input" id="ct-exec-shell" disabled={opening}
          value={['sh', 'bash', 'zsh'].includes(customCommand) ? customCommand : ''}
          onchange={(e) => customCommand = e.currentTarget.value}>
          <option value="">Automatic or custom command</option>
          {#each ['sh', 'bash', 'zsh'] as shell}<option value={shell}>{shell}</option>{/each}
        </select>
      </div>
      <div class="field ct-exec-cmd">
        <label for="ct-exec-cmd-input">Command (optional)</label>
        <input
          id="ct-exec-cmd-input"
          class="input ct-mono"
          dir="ltr"
          bind:value={customCommand}
          placeholder="Default interactive shell (bash / sh)"
          disabled={opening}
        />
      </div>

      <button type="button" class="btn primary" onclick={() => void openShell(contextKey)} disabled={opening}>
        <Icon name="terminal" size={13} />
        {opening ? 'Opening shell…' : 'Open shell'}
      </button>

      {#if error}
        <p class="ct-exec-err">{error}</p>
      {/if}
    </div>
  {/if}
</div>

<style>
  .ct-exec {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-block-size: 0;
  }
  .ct-exec-bar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 12px;
    border-block-end: 1px solid var(--border);
    font-size: var(--fs-s);
    flex-shrink: 0;
  }
  .ct-exec-title {
    min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
    font-family: var(--font-mono);
    font-weight: 500;
  }
  .ct-exec-status {
    color: var(--text-dim);
  }
  .ct-exec-spacer {
    flex: 1;
  }
  .ct-exec-term {
    flex: 1;
    min-block-size: 260px;
    background: var(--term-bg);
  }
  .ct-exec-launch {
    padding: 18px 16px;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 10px;
    max-inline-size: 520px;
  }
  .ct-exec-desc {
    margin: 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
    line-height: 1.5;
  }
  .ct-exec-cmd {
    inline-size: 100%;
    margin-block-end: 2px;
  }
  .ct-mono {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .ct-exec-note {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 18px 16px;
    color: var(--text-dim);
    font-size: var(--fs-m);
  }
  .ct-exec-err {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }
  .ct-exec-close-err {
    padding: 6px 12px;
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    flex-shrink: 0;
  }
</style>
