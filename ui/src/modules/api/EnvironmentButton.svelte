<script lang="ts">
  // The environment, beside the page title: which one requests are sent with,
  // and in its menu everything about it: switch, look inside, edit.
  import Icon from '../../lib/components/Icon.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { environmentLabel } from './environmentLabels.svelte';
  import { isProdApiEnv } from './prodGuard';

  interface Props {
    /** Look inside: its variables and the session overrides, without leaving the request. */
    onlook: () => void;
    onmanage: () => void;
    onnew: () => void;
    /** The person is on the button: download what its menu opens. */
    onwarm?: () => void;
  }
  let { onlook, onmanage, onnew, onwarm }: Props = $props();

  const name = $derived(apiClient.activeEnv ? environmentLabel(apiClient.activeEnv) : null);
  const prod = $derived(isProdApiEnv(apiClient.activeEnv?.name ?? null));

  function openMenu(e: MouseEvent): void {
    const canEdit = apiClient.home.canEdit;
    const items: MenuItem[] = apiClient.environments.map((env) => ({
      label: environmentLabel(env),
      icon: env.is_active ? 'check' : 'dot',
      disabled: !canEdit,
      action: () => void apiClient.activateEnvironment(env.id),
    }));
    if (items.length) items.push({ separator: true });
    items.push(
      { label: name ? `Look inside “${name}”…` : 'Look at session variables…', pinned: true, icon: 'eye', action: onlook },
      { label: 'Manage environments…', pinned: true, icon: 'globe', action: onmanage },
    );
    if (canEdit) items.push({ label: 'New environment…', pinned: true, icon: 'plus', action: onnew });
    ctxMenu.show(e, items, { filter: apiClient.environments.length >= 8, filterPlaceholder: 'Find an environment', wide: true });
  }
</script>

<button class="btn small env-btn" onclick={openMenu} onpointerenter={onwarm} onfocus={onwarm} aria-haspopup="menu"
  aria-label="Environment: {name ?? 'No environment'}{prod ? ' (production)' : ''}" title={name || 'Choose an environment for request variables'}>
  <Icon name="globe" size={12} />
  <span class="env-v" class:none={!name}>{name ?? 'No environment'}</span>
  <Icon name="chevronDown" size={12} />
</button>
{#if prod}<EnvBadge env="prod" />{/if}

<style>
  .env-btn {
    gap: 6px;
    max-inline-size: 220px;
  }
  .env-v {
    /* A flex item won't shrink below its text without this — the ellipsis never shows. */
    min-width: 0;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .env-v.none {
    color: var(--text-dim);
  }
  @media (max-width: 640px), (max-height: 500px) and (pointer: coarse) {
    /* Finger-sized, but drawn as tall as elsewhere: the box is a layer behind the words. */
    .env-btn { position: relative; isolation: isolate; max-inline-size: clamp(82px, 42vw, 200px); min-block-size: 44px; border-color: transparent; background: none; }
    .env-btn::before { content: ''; position: absolute; z-index: -1; inset-inline: 0; inset-block: calc(50% - 14px); border: 1px solid var(--separator); border-radius: var(--radius-s); background: var(--surface); }
    .env-btn > :global(svg:first-child) { display: none; }
  }
</style>
