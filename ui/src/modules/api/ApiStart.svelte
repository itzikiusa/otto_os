<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import { repoLinks } from './repo/repoLinks.svelte';
  import { startMessage } from './message/messageConnections.svelte';
  let { create, onimport }: { create: (value: string, name?: string) => Promise<void>; onimport: () => void } = $props();
  let address = $state('');
  let busy = $state(false);
  function paste(e: ClipboardEvent): void {
    // A one-line input strips newlines, leaving curl line continuations
    // behind. Parse the original command, just like the request URL bar.
    const text = e.clipboardData?.getData('text/plain') ?? '';
    if (!address && /^\s*curl\s/i.test(text) && /[\r\n]/.test(text)) {
      e.preventDefault();
      void start(text.trim());
    }
  }
  async function start(value: string, name?: string): Promise<void> {
    if (busy) return;
    busy = true;
    try { await create(value, name); } finally { busy = false; }
  }
</script>

<div class="onboard">
  <section>
    <h2>Create your first request</h2>
    <p>Start with a URL or a curl command. You can review and edit the request before sending.</p>
    <form onsubmit={e => { e.preventDefault(); void start(address.trim()); }}>
      <input class="input mono" dir="ltr" aria-label="URL or curl command" placeholder="https://api.example.com/orders"
        spellcheck="false" autocomplete="off" onpaste={paste} disabled={busy} bind:value={address} />
      <button type="submit" class="btn primary" disabled={busy}><Icon name="plus" size={14} /> New request</button>
    </form>
    <div class="choices">
      <button disabled={busy} onclick={onimport}>
        <Icon name="download" size={16} />
        <span>Import from curl, Postman or OpenAPI…</span>
        <Icon name="chevronRight" size={14} />
      </button>
      <button disabled={busy} onclick={() => repoLinks.open()}>
        <Icon name="branch" size={16} />
        <span>Add a repository…</span>
        <Icon name="chevronRight" size={14} />
      </button>
      <button disabled={busy} onclick={startMessage}>
        <Icon name="send" size={16} />
        <span>Send a message to Kafka, SQS, RabbitMQ or ActiveMQ</span>
        <Icon name="chevronRight" size={14} />
      </button>
      <button disabled={busy} onclick={() => void start('https://httpbin.org/json', 'Example: get JSON')}>
        <Icon name="globe" size={16} />
        <span>Try an example request<small>GET　https://httpbin.org/json</small></span>
        <Icon name="chevronRight" size={14} />
      </button>
    </div>
    <p class="limits">Otto sends requests from the connected Mac. Localhost and private networks are blocked unless an admin allows them.</p>
  </section>
</div>

<style>
  .onboard { flex: 1; overflow-y: auto; padding: clamp(20px, 8%, 80px) 20px; }
  section { max-inline-size: 564px; margin-inline: auto; }
  form { display: flex; gap: 8px; flex-wrap: wrap; }
  form input { flex: 1 1 240px; min-inline-size: 0; }
  form button { flex: 1 0 auto; }
  form :is(input, button) { min-block-size: 40px; }
  @media (max-width: 640px), (pointer: coarse) { form :is(input, button) { min-block-size: 44px; } }
  h2 { font-size: var(--fs-2xl); margin: 0; }
  p { font-size: var(--fs-m); color: var(--text-dim); line-height: 1.5; margin: 8px 0 20px; }
  .choices { margin: 24px 0 12px; border: 1px solid var(--border); border-radius: var(--radius-m); overflow: hidden; }
  .choices button { display: flex; gap: 12px; padding: 16px; align-items: center; inline-size: 100%; cursor: pointer; color: var(--accent-text); background: var(--surface); border: 0; text-align: start; }
  .choices button + button { border-block-start: 1px solid var(--separator); }
  .choices button:hover, .choices button:focus-visible { background: var(--accent-soft); }
  .choices span { flex: 1; color: var(--text); font-size: var(--fs-m); font-weight: 500; }
  small { display: block; margin-block-start: 4px; font-family: var(--font-mono); overflow-wrap: anywhere; }
  small, .limits { font-size: var(--fs-s); color: var(--text-dim); }
</style>
