<script lang="ts">
  // A Claude row's opt-in "Check with Anthropic…" action (off by default).
  // On: the daemon runs that login's own `claude` CLI and asks it for plan
  // usage (PUT /usage/limits/claude-check, POST …/run); Otto never reads the
  // login. Turning it on confirms first and says what runs and where it goes.
  // While on, a check that is missing or older than the daemon's 5-minute
  // cache runs when the page opens and again on the page's 60 s poll once it
  // is due (never while the tab is hidden, never more than once per 5 min);
  // "Check now" runs one on demand.
  import { onDestroy } from 'svelte';
  import { api } from '../../lib/api/client';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import type { AccountLimits, ClaudeCheck, LimitsResp } from '../../lib/api/types/usage-limits';
  import { CHECK_CONFIRM, autoCheckDue, checkStatusText } from './limitsText';

  interface Props {
    row: AccountLimits;
    /** The row's check state (the parent renders this only when it is known). */
    check: ClaudeCheck;
    now: number;
    lastReadAt: number;
    /** The refreshed page answer after a change. */
    onresp: (resp: LimitsResp) => void;
  }
  let { row, check, now, lastReadAt, onresp }: Props = $props();

  let busy = $state(false);
  // A sign-out removes the row. A check from the old user must not repopulate
  // the shared limits store (or start another check after confirmation).
  let closed = false;
  onDestroy(() => { closed = true; });
  /** The page clock at our last automatic run (not reactive: bookkeeping). */
  let lastAutoAt: number | null = null;

  async function run(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      const nextRows = await api.post<LimitsResp>('/usage/limits/claude-check/run', { key: row.key });
      if (!closed) onresp(nextRows);
    } catch (e) {
      if (!closed) toasts.error('Couldn’t check with Anthropic', loadErrorText(e));
    } finally {
      busy = false;
    }
  }

  async function toggle(next: boolean): Promise<void> {
    if (busy) return;
    if (next && !(await confirmer.ask(CHECK_CONFIRM, { title: `Check ${row.label} with Anthropic?`, confirmLabel: 'Turn on', danger: false }))) return;
    if (closed) return;
    busy = true;
    try {
      const nextRows = await api.put<LimitsResp>('/usage/limits/claude-check', { key: row.key, enabled: next });
      if (!closed) onresp(nextRows);
    } catch (e) {
      if (!closed) toasts.error(next ? 'Couldn’t turn on the check' : 'Couldn’t turn off the check', loadErrorText(e));
      return;
    } finally {
      busy = false;
    }
    if (!closed && next) await run();
  }

  // Re-evaluated whenever `lastReadAt` moves (the parent's poll, which pauses while
  // the tab is hidden) or the check state changes.
  $effect(() => {
    const hidden = typeof document !== 'undefined' && document.visibilityState === 'hidden';
    if (autoCheckDue(check, lastReadAt, lastAutoAt, hidden)) {
      lastAutoAt = lastReadAt;
      void run();
    }
  });
</script>

<div class="check" data-testid="limits-check-{row.key}">
  <span class="acts">
    {#if check.enabled}
      <button class="act" disabled={busy || check.checking} onclick={() => void run()}>Check now</button>
    {/if}
    <!-- One switch in words: the row says what it does, not "on" or "off". -->
    <button class="act" class:quiet={check.enabled} role="switch" aria-checked={check.enabled} aria-label="Check {row.label} with Anthropic"
      title={check.enabled ? 'Stop checking this login with Anthropic' : 'Ask Anthropic, through this login’s own claude CLI'}
      disabled={busy} onclick={() => void toggle(!check.enabled)}>{check.enabled ? 'Turn off' : 'Check with Anthropic…'}</button>
  </span>
  <span class="status" class:sr-only={!check.enabled && !busy} data-testid="limits-check-status">{checkStatusText(check, busy, now)}</span>
</div>

<style>
  .check {
    display: grid;
    justify-items: end;
    max-inline-size: 260px;
    min-inline-size: 0;
  }
  .acts { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: var(--sp-5); }
  .act {
    border: 0;
    padding: 0;
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
    text-align: end;
  }
  .act:hover:not(:disabled) { text-decoration: underline; }
  .act:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
  .act:disabled { color: var(--text-dim); cursor: default; }
  .quiet { color: var(--text-dim); }
  .status {
    font-size: var(--fs-s);
    color: var(--text-dim);
    text-align: end;
    overflow-wrap: anywhere;
  }
  @media (pointer: coarse) {
    .act { min-block-size: 44px; }
  }
</style>
