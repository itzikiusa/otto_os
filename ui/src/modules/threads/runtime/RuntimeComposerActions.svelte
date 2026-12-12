<script lang="ts">
  // The composer's ONE primary button (composerSend.ts): Send when idle;
  // Stop while the agent works and nothing is typed; with a draft, the
  // mid-turn delivery it will do (Queue / Steer, named in its icon, tooltip
  // and label), and Stop steps back to a small quiet control beside it.
  // While the agent waits on the person (the attention dock), Stop is quiet
  // too, so the dock's answer is the one primary action. Stop's keys (Esc /
  // ⌘.) are stopKeys.ts. A press on it keeps the caret in the composer, so
  // a phone's keyboard stays up for the next message.
  import Icon, { type IconName } from '../../../lib/components/Icon.svelte';
  import { isMacPlatform } from '../../../lib/keys';
  import { primaryLabel, type PrimaryAction } from './composerSend';

  interface Props {
    action: PrimaryAction;
    /** The agent takes a message mid-turn (`caps.steer`). */
    canSteer: boolean;
    agent: string;
    sendDisabled: boolean;
    stopping: boolean;
    pending?: boolean;
    /** The agent waits on an answer in the dock: Stop is secondary. */
    waiting: boolean;
    /** Stop shows beside the primary (a turn runs with a draft typed). */
    running: boolean;
    stopTestId: string;
    sendTestId: string;
    onstop: () => void;
    onsend: () => void;
    onalt?: () => void;
  }
  let { action, canSteer, agent, sendDisabled, stopping, pending = false, waiting, running, stopTestId, sendTestId, onstop, onsend, onalt }: Props = $props();
  const mac = isMacPlatform();
  const stopKeys = mac ? 'Esc · ⌘.' : 'Esc · Ctrl+.';
  const coarse = typeof matchMedia === 'function' && matchMedia('(pointer: coarse)').matches; // ui-guards: allow — input capability for the shortcut hint
  const altKey = coarse ? '' : ` (${mac ? '⌘↵' : 'Ctrl+↵'})`;
  const ICON: Record<Exclude<PrimaryAction, 'stop'>, IconName> = { send: 'arrowUp', queue: 'clock', steer: 'zap' };
  const named = $derived(primaryLabel(action, { agent, canSteer, mac }));
  const altAction = $derived<Exclude<PrimaryAction, 'stop' | 'send'> | null>(
    running && canSteer && (action === 'queue' || action === 'steer') ? (action === 'queue' ? 'steer' : 'queue') : null,
  );
</script>

{#if running}
  <button
    type="button"
    class="rt-send stop"
    class:quiet={waiting || action !== 'stop'}
    class:small={action !== 'stop'}
    aria-label="Stop the turn"
    aria-keyshortcuts="Escape"
    title="Stop ({stopKeys})"
    data-testid={stopTestId}
    disabled={stopping}
    onclick={onstop}
  >
    <Icon name="stop" size={action === 'stop' ? 14 : 12} />
  </button>
{/if}
{#if action !== 'stop'}
  {#if altAction && onalt}
    <button
      type="button"
      class="rt-alt"
      aria-label={altAction === 'steer' ? 'Steer mid-turn' : 'Queue after turn'}
      title={(altAction === 'steer' ? 'Steer mid-turn' : 'Queue after turn') + altKey}
      disabled={sendDisabled}
      onmousedown={(e) => e.preventDefault()}
      onclick={onalt}
    >
      <Icon name={ICON[altAction]} size={12} />
      <span class="rt-word">{altAction === 'steer' ? 'Steer' : 'Queue'}</span>
    </button>
  {/if}
  <button
    type="button"
    class="rt-send"
    class:worded={action !== 'send'}
    aria-label={pending ? 'Sending message' : named.label}
    aria-busy={pending}
    title={pending ? 'Sending…' : coarse ? named.label : named.title}
    data-testid={sendTestId}
    data-delivery={action}
    disabled={sendDisabled}
    onmousedown={(e) => e.preventDefault()}
    onclick={onsend}
  >
    {#if pending}<span class="spinner" aria-hidden="true"></span>
    {:else}<Icon name={ICON[action]} size={action === 'send' ? 16 : 14} />{/if}
    <!-- Queue / Steer say their word (a narrow phone keeps the icon + its label). -->
    {#if action !== 'send'}<span class="rt-word" aria-hidden="true">{action === 'queue' ? 'Queue' : 'Steer'}</span>{/if}
  </button>
{/if}

<style>
  .rt-send {
    display: grid;
    place-items: center;
    flex-shrink: 0;
    inline-size: 30px;
    block-size: 30px;
    border: 0;
    border-radius: 50%;
    background: var(--accent-solid);
    color: var(--accent-contrast);
    cursor: pointer;
  }
  /* Queue / Steer: a pill with the word beside the icon. */
  .rt-send.worded {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    inline-size: auto;
    padding-inline: 10px 12px;
    border-radius: 999px;
    font: inherit;
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .rt-send.stop {
    background: var(--text);
    color: var(--bg);
  }
  .rt-send.stop.quiet {
    border: 1px solid var(--border-strong);
    background: transparent;
    color: var(--text);
  }
  .rt-send.stop.quiet:hover:not(:disabled) {
    background: var(--hover);
  }
  .rt-send.small {
    inline-size: 24px;
    block-size: 24px;
  }
  .rt-alt {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    block-size: 28px;
    padding-inline: 8px;
    border: 1px solid var(--border-strong);
    border-radius: 999px;
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    font-weight: 500;
    cursor: pointer;
    flex-shrink: 0;
  }
  .rt-alt:hover:not(:disabled) {
    background: var(--hover);
    color: var(--text);
  }
  .rt-alt:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .rt-alt:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }
  .rt-send:disabled {
    background: var(--surface-3);
    color: var(--text-dim);
    cursor: default;
  }
  .rt-send:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }
  /* Touch: the primary gets a full 44 px+ target; the secondary Stop a 44 px one. */
  @media (pointer: coarse) {
    .rt-alt {
      min-block-size: calc(var(--hit-min) + 8px);
      min-inline-size: calc(var(--hit-min) + 8px);
      padding-inline: 10px;
    }
    .rt-send {
      inline-size: calc(var(--hit-min) + 8px);
      block-size: calc(var(--hit-min) + 8px);
    }
    .rt-send.worded {
      inline-size: auto;
      min-inline-size: calc(var(--hit-min) + 8px);
    }
    .rt-send.small {
      inline-size: calc(var(--hit-min) + 8px);
      block-size: calc(var(--hit-min) + 8px);
    }
  }
  @media (max-width: 640px) {
    .rt-send.worded {
      justify-content: center;
      padding-inline: 8px;
    }
  }
  /* Keep both delivery words and the touch targets, dropping the redundant
     icons before the last button can run off the side of the phone. */
  @container (max-inline-size: 480px) {
    .rt-alt,
    .rt-send.worded {
      justify-content: center;
      padding-inline: 4px;
    }
    .rt-alt > :global(svg),
    .rt-send.worded > :global(svg) {
      display: none;
    }
  }
  @container (max-inline-size: 380px) {
    .rt-alt,
    .rt-send.worded {
      font-size: var(--fs-xs);
      padding-inline: 2px;
    }
  }
</style>
