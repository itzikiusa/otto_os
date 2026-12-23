<script lang="ts">
  // A RabbitMQ or ActiveMQ connection. Passwords and keys go to the Keychain
  // and never come back here: the form only knows whether one is stored.
  import { untrack } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import Switch from '../../../lib/components/Switch.svelte';
  import { api } from '../../../lib/api/client';
  import { BROKER_LABEL } from '../../../lib/api/messageShape';
  import type { BrokerKind, MessageConnection, MessageEnvironment, TestMessageConnectionResp } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { sendConfirmed } from '../../../lib/stores/apiClient/confirmSend';
  import { auth } from '../../../lib/stores/auth.svelte';
  import KubernetesRoutePicker from '../KubernetesRoutePicker.svelte';
  import { connectionBody, connectionDraft, connectionProblem, defaultPort, type ConnectionDraft } from './connectionModel';

  interface Props { kind: BrokerKind; connection: MessageConnection | null; onsaved: (c: MessageConnection) => void; onback: () => void }
  let { kind, connection, onsaved, onback }: Props = $props();
  const uid = $props.id();

  let d = $state<ConnectionDraft>(untrack(() => connectionDraft(kind, connection)));
  const first = untrack(() => JSON.stringify(d));
  const dirty = $derived(JSON.stringify(d) !== first);
  let through = $state(untrack(() => (d.k8s_route ? 'k8s' : d.ssh_connection_id ? `ssh:${d.ssh_connection_id}` : '')));
  let certificates = $state(untrack(() => !!(d.ca_pem || d.client_cert_pem)));
  let busy = $state<'save' | 'test' | null>(null);
  let error = $state('');
  let tested = $state.raw<TestMessageConnectionResp | null>(null);
  const missing = $derived(through === 'k8s' && !d.k8s_route ? 'Choose all four parts of the Kubernetes target.' : connectionProblem(d));
  const sshGone = $derived(!!d.ssh_connection_id && !apiClient.sshConnections.some((c) => c.id === d.ssh_connection_id));
  const clusters = $derived(auth.can('kubernetes', 'view'));
  $effect(() => untrack(() => void apiClient.loadSshConnections()));

  function choose(to: string): void {
    through = to;
    d.ssh_connection_id = to.startsWith('ssh:') ? to.slice(4) : null;
    if (to !== 'k8s') d.k8s_route = null;
  }

  async function run(what: 'save' | 'test'): Promise<void> {
    if (busy) return;
    tested = null;
    error = missing ?? '';
    if (missing) return;
    const base = apiClient.base();
    busy = what;
    try {
      const body = connectionBody(d);
      if (what === 'save') {
        const path = `${base}/message-connections`;
        onsaved(connection
          ? await api.patch<MessageConnection>(`${path}/${encodeURIComponent(connection.id)}`, body)
          : await api.post<MessageConnection>(path, body));
        return;
      }
      tested = await sendConfirmed(
        ({ confirm_target }) => api.long.post<TestMessageConnectionResp>(`${base}/message-connections/test`, { kind, draft: body, ...(connection ? { id: connection.id } : {}), confirm_target }),
        async () => false,
        () => true,
      );
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      busy = null;
    }
  }
</script>

{#snippet text(key: 'name' | 'hosts' | 'port' | 'vhost' | 'username', label: string, placeholder: string)}
  <div class="field">
    <label for="{uid}-{key}">{label}</label>
    <input id="{uid}-{key}" class="input" class:mono={key !== 'name'} dir={key === 'name' ? 'auto' : 'ltr'} {placeholder} bind:value={d[key]} spellcheck="false" autocomplete="off" />
  </div>
{/snippet}
{#snippet stored(what: string, change: () => void)}
  <div class="stored"><Icon name="key" size={12} /><span>Stored in the Keychain</span>
    <button type="button" class="btn small" aria-label="Change the {what}" onclick={change}>Change</button></div>
{/snippet}

<Modal title={connection ? `Edit ${connection.name}` : `New ${BROKER_LABEL[kind]} connection`} width={620} dismissable={!busy} {dirty} onclose={onback}>
  <form id="{uid}-form" onsubmit={(e) => { e.preventDefault(); void run('save'); }}>
    <div class="grid">
      {@render text('name', 'Name', 'Orders, staging')}
      <div class="field">
        <label for="{uid}-env">Environment</label>
        <select id="{uid}-env" class="input" value={d.environment} onchange={(e) => (d.environment = e.currentTarget.value as MessageEnvironment)}>
          <option value="dev">Development</option><option value="staging">Staging</option><option value="prod">Production: asks before every send</option>
        </select>
      </div>
      {#if kind === 'activemq'}
        <div class="field">
          <label for="{uid}-flavour">Broker</label>
          <select id="{uid}-flavour" class="input" value={d.flavour} onchange={(e) => (d.flavour = e.currentTarget.value as 'classic' | 'artemis')}>
            <option value="classic">ActiveMQ Classic</option><option value="artemis">ActiveMQ Artemis</option>
          </select>
        </div>
      {/if}
      {@render text('hosts', 'Hosts', 'mq1.example.com, mq2.example.com')}
      {@render text('port', kind === 'activemq' ? 'STOMP port' : 'Port', String(defaultPort(kind, d.tls)))}
      {#if kind === 'rabbitmq'}{@render text('vhost', 'Virtual host', '/')}{/if}
      {@render text('username', 'User', kind === 'rabbitmq' ? 'guest' : 'admin')}
      <div class="field">
        {#if d.password === null}
          <span class="field-label">Password</span>
          {@render stored('password', () => (d.password = ''))}
        {:else}
          <label for="{uid}-password">Password</label>
          <input id="{uid}-password" class="input mono" dir="ltr" type="password" bind:value={d.password} autocomplete="new-password" placeholder={connection?.settings?.has_password ? 'Leave empty to remove it' : ''} />
        {/if}
      </div>
    </div>

    <div class="toggle"><Switch checked={d.tls} label="Use TLS" onchange={(on) => (d.tls = on)} /><span>Use TLS</span></div>
    {#if d.tls}
      {#if certificates}
        <div class="field">
          <label for="{uid}-ca">CA certificate (PEM), when the broker’s isn’t publicly trusted</label>
          <textarea id="{uid}-ca" class="input mono grow" dir="ltr" style:--min-rows="3" bind:value={d.ca_pem} spellcheck="false" placeholder="-----BEGIN CERTIFICATE-----"></textarea>
        </div>
        <div class="field">
          <label for="{uid}-cert">Client certificate (PEM)</label>
          <textarea id="{uid}-cert" class="input mono grow" dir="ltr" style:--min-rows="3" bind:value={d.client_cert_pem} spellcheck="false" placeholder="-----BEGIN CERTIFICATE-----"></textarea>
        </div>
        <div class="field">
          {#if d.client_key === null}
            <span class="field-label">Client private key</span>
            {@render stored('client key', () => (d.client_key = ''))}
          {:else}
            <label for="{uid}-key">Client private key (PEM), kept in the Keychain</label>
            <textarea id="{uid}-key" class="input mono grow" dir="ltr" style:--min-rows="3" bind:value={d.client_key} spellcheck="false" autocomplete="off"></textarea>
          {/if}
        </div>
      {:else}
        <button type="button" class="btn small ghost certificates" onclick={() => (certificates = true)}>Certificates…</button>
      {/if}
    {/if}

    <div class="field">
      <label for="{uid}-through">Connect through</label>
      <select id="{uid}-through" class="input" value={through} onchange={(e) => choose(e.currentTarget.value)}>
        <option value="">Directly from this Mac</option>
        {#each apiClient.sshConnections as c (c.id)}<option value="ssh:{c.id}">SSH tunnel: {c.name}</option>{/each}
        {#if sshGone}<option value="ssh:{d.ssh_connection_id}">SSH tunnel: no longer available</option>{/if}
        <option value="k8s" disabled={!clusters && through !== 'k8s'}>Kubernetes: port-forward</option>
      </select>
      {#if through === 'k8s'}<KubernetesRoutePicker value={d.k8s_route} onchange={(route) => (d.k8s_route = route)} />{/if}
    </div>
  </form>
  {#if error}<p class="problem" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
  {#if tested}
    <p class={tested.ok ? 'good' : 'problem'} use:announceShown={{ text: tested.message, assertive: !tested.ok }}>{tested.message}{tested.ok ? ` · ${tested.latency_ms} ms` : ''}</p>
  {/if}
  {#snippet footer()}
    <button type="button" class="btn" disabled={!!busy} onclick={() => void run('test')}>{busy === 'test' ? 'Testing…' : 'Test'}</button>
    <span class="space"></span>
    <button type="button" class="btn" disabled={!!busy} onclick={onback}>Cancel</button>
    <button type="submit" form="{uid}-form" class="btn primary" disabled={!!busy}>{busy === 'save' ? 'Saving…' : 'Save'}</button>
  {/snippet}
</Modal>

<style>
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(240px, 100%), 1fr)); gap: 0 12px; }
  .toggle, .stored { display: flex; align-items: center; gap: 8px; font-size: var(--fs-m); }
  .toggle { margin-block-end: 12px; }
  /* Its words start where the fields do. */
  .certificates { margin-inline-start: -8px; margin-block-end: 12px; }
  .stored { min-block-size: 32px; font-size: var(--fs-s); color: var(--text-dim); flex-wrap: wrap; }
  .problem, .good { margin: 8px 0 0; font-size: var(--fs-s); line-height: 1.45; overflow-wrap: anywhere; }
  .problem { color: var(--danger); }
  .good { color: var(--success); }
  .space { flex: 1; }
  @media (max-width: 640px), (pointer: coarse) { form :is(input:not([type='checkbox']), select, button) { min-block-size: 44px; } }
</style>
