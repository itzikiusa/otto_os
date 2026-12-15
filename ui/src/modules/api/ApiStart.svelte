<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  let { create, onimport, example }: { create: () => void; onimport: () => void; example: () => void } = $props();
</script>

<div class="onboard">
  <section>
    <h2>Create your first request</h2>
    <p>Enter an address, paste a curl command or open a saved collection.</p>
    <button class="btn primary" onclick={create}><Icon name="plus" /> New request</button>
    <div class="choices">
      <button onclick={onimport}>
        <Icon name="download" size={16} />
        <span>Import from curl, Postman or OpenAPI…</span>
        <Icon name="chevronRight" size={14} />
      </button>
      <button onclick={example}>
        <Icon name="play" size={16} />
        <span>Try an example request<small>GET　https://httpbin.org/json</small></span>
        <Icon name="chevronRight" size={14} />
      </button>
    </div>
    <p class="limits">Otto sends requests from the connected Mac. Localhost and private networks are blocked unless an admin allows them.</p>
  </section>
</div>

<style>
  .onboard { flex: 1; overflow-y: auto; padding: clamp(20px, 8%, 80px) 20px; }
  section { max-inline-size: 500px; margin-inline: auto; }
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
