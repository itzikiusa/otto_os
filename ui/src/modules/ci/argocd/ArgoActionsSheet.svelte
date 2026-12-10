<script lang="ts">
  // The phone's actions sheet for one Argo CD application (mockup phone 10):
  // the same items as the desktop ⋯ menu (argoActions `appActionItems`), each
  // with what it does; unavailable ones disabled with the reason. Choosing one
  // closes the sheet and starts that action's own confirmation.
  import Modal from '../../../lib/components/Modal.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { isProdEnv } from '../../../lib/confirmProd';
  import type { ArgoCdConnection } from '../../../lib/api/types';
  import type { ArgoActionItem } from './argoActions';

  interface Props {
    conn: ArgoCdConnection;
    app: string;
    items: readonly ArgoActionItem[];
    onclose: () => void;
  }
  let { conn, app, items, onclose }: Props = $props();
  const pick = (it: ArgoActionItem) => {
    onclose();
    it.run();
  };
</script>

<Modal title={app} width={460} bottom {onclose}>
  <p class="lead">
    Each action confirms what it does and who sees it.{#if isProdEnv(conn.environment)}{' '}This connection is <b class="prod">prod</b>: it asks for the application name.{/if}
  </p>
  <ul class="acts" data-testid="argo-actions-sheet">
    {#each items as it, i (it.id)}
      {#if it.group && it.group !== items[i - 1]?.group}<li class="group">{it.group}</li>{/if}
      <li>
        <button type="button" class="act" class:danger={it.danger} disabled={!!it.disabled} title={it.disabled} onclick={() => pick(it)}>
          <span class="ic"><Icon name={it.icon} size={16} /></span>
          <span class="txt"><span class="label">{it.label}</span><span class="about">{it.disabled ?? it.about}</span></span>
        </button>
      </li>
    {/each}
  </ul>
</Modal>

<style>
  .lead {
    margin: 0 0 8px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .prod {
    color: var(--danger);
  }
  .acts {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .group {
    padding: 12px 4px 4px;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--text-dim);
  }
  .act {
    display: flex;
    align-items: center;
    gap: 12px;
    inline-size: 100%;
    min-block-size: 56px;
    padding: 6px 4px;
    border: 0;
    border-block-end: 1px solid var(--separator);
    background: transparent;
    color: var(--text);
    text-align: start;
    cursor: pointer;
  }
  .act:disabled {
    color: var(--text-dim);
    cursor: default;
  }
  .act.danger:not(:disabled) .label {
    color: var(--danger);
  }
  .ic {
    flex: none;
    inline-size: 32px;
    block-size: 32px;
    display: grid;
    place-items: center;
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .txt {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
  }
  .label {
    font-size: var(--fs-m);
  }
  .about {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
