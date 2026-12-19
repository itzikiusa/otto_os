<script lang="ts">
  // "Restart to update to <version>": the one small accent button by the
  // account chip — the restart glyph + "Update", so it never truncates and the
  // chip keeps its name; the version is in its title / name and the confirm
  // (rail: an icon) — while a downloaded, verified update is
  // staged. It counts what keeps running, confirms once when anything does
  // (updates.restartNow), then the shell installs and relaunches. Desktop app
  // + root + release build only; nothing renders otherwise.
  import Icon from '../lib/components/Icon.svelte';
  import { auth } from '../lib/stores/auth.svelte';
  import { isDesktopApp } from '../lib/desktop';
  import { updates, readyVersion } from '../lib/stores/updates.svelte';

  let { rail = false }: { rail?: boolean } = $props();
  const v = $derived(isDesktopApp && auth.isRoot ? readyVersion(updates.state) : null);
  const newer = $derived(updates.state?.phase === 'staged' ? updates.state.newer ?? null : null);
  const restarting = $derived(updates.restarting || updates.state?.phase === 'restarting');
  const busy = $derived(restarting || updates.checkingBeforeRestart);
  const label = $derived(
    restarting
      ? 'Restarting…'
      : updates.checkingBeforeRestart
        ? 'Checking for a newer update…'
        : newer
          ? `Otto ${newer.version} is available (Otto ${v} ready to install)`
          : `Restart to update to ${v}`,
  );
</script>

{#if v}
  <button
    class={rail ? 'rail-restart' : 'btn small primary restart'}
    onclick={() => void updates.restartNow()}
    disabled={busy}
    title={label}
    aria-label={label}
    data-testid="update-restart"
  >
    {#if rail}
      <Icon name="refresh" size={16} />
      <span class="dot" aria-hidden="true"></span>
    {:else}
      <Icon name="refresh" size={12} />Update
    {/if}
  </button>
{/if}

<style>
  .restart {
    flex-shrink: 0;
    gap: 4px;
    padding-inline: 6px;
    white-space: nowrap;
  }
  .rail-restart {
    position: relative;
    display: grid;
    place-items: center;
    flex-shrink: 0;
    inline-size: 30px;
    block-size: 30px;
    border: none;
    border-radius: var(--radius-s);
    background: var(--accent-soft);
    color: var(--accent-text);
    cursor: pointer;
  }
  .rail-restart:hover {
    background: var(--hover);
  }
  .rail-restart:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .rail-restart:disabled {
    cursor: default;
    opacity: var(--disabled-opacity);
  }
  .dot {
    position: absolute;
    inset-block-start: 4px;
    inset-inline-end: 4px;
    inline-size: 7px;
    block-size: 7px;
    border-radius: 50%;
    background: var(--accent-solid);
  }
  @media (pointer: coarse), (max-width: 640px) {
    .rail-restart {
      inline-size: 44px;
      block-size: 44px;
    }
  }
</style>
