<script lang="ts">
  // What the broker does with the message, and the properties few messages
  // need. Only what this broker has is shown.
  import Switch from '../../../lib/components/Switch.svelte';
  import type { MessageSettings } from '../../../lib/api/types';

  interface Props { message: MessageSettings; onchange: (patch: Partial<MessageSettings>) => void }
  let { message: m, onchange }: Props = $props();
  const uid = $props.id();
  const rabbit = $derived(m.target.kind === 'rabbitmq');
  /** Opened by hand, or because something in it is set. */
  let more = $state(false);
  const extra = $derived(more || !!(m.message_id || m.correlation_id || m.reply_to || m.message_type));
  const num = (v: string): number | null => (v === '' || !Number.isFinite(Number(v)) ? null : Math.max(0, Math.trunc(Number(v))));
</script>

{#snippet text(key: 'correlation_id' | 'reply_to' | 'message_type' | 'content_type' | 'message_id', label: string, placeholder: string)}
  <div class="field">
    <label for="{uid}-{key}">{label}</label>
    <input id="{uid}-{key}" class="input mono" dir="ltr" value={m[key]} {placeholder} spellcheck="false" autocomplete="off" oninput={(e) => onchange({ [key]: e.currentTarget.value })} />
  </div>
{/snippet}
{#snippet number(key: 'priority' | 'ttl_ms', label: string, placeholder: string, max?: number)}
  <div class="field">
    <label for="{uid}-{key}">{label}</label>
    <input id="{uid}-{key}" class="input" type="number" min="0" {max} step="1" value={m[key] ?? ''} {placeholder} oninput={(e) => onchange({ [key]: num(e.currentTarget.value) })} />
  </div>
{/snippet}
{#snippet toggle(key: 'persistent' | 'mandatory', label: string, hint: string)}
  <div class="toggle">
    <div><div>{label}</div><p>{hint}</p></div>
    <Switch checked={m[key]} {label} onchange={(on) => onchange({ [key]: on })} />
  </div>
{/snippet}

{#if m.target.kind === 'sqs'}
  {@const t = m.target}
  <div class="grid">
    <div class="field">
      <label for="{uid}-region">Region</label>
      <input id="{uid}-region" class="input mono" dir="ltr" value={t.region} placeholder="The account’s region" spellcheck="false" autocomplete="off"
        oninput={(e) => onchange({ target: { ...t, region: e.currentTarget.value } })} />
    </div>
  </div>
{:else}
  {@render toggle('persistent', 'Persistent', 'The broker writes the message to disk, so it survives a restart.')}
  {#if rabbit}{@render toggle('mandatory', 'Must reach a queue', 'RabbitMQ returns a message no queue takes, and Otto reports it as an error. When off, such a message is dropped and still confirmed.')}{/if}
  <div class="grid">
    {@render number('priority', 'Priority', rabbit ? 'None' : '4', rabbit ? 255 : 9)}
    {@render number('ttl_ms', rabbit ? 'Expires after (ms)' : 'Time to live (ms)', 'Never')}
    {#if rabbit}{@render text('content_type', 'Content type', 'From the body format')}{:else}{@render text('correlation_id', 'Correlation ID', 'None')}{/if}
    {#if !rabbit}{@render text('reply_to', 'Reply to', '/queue/answers')}{@render text('message_type', 'JMS type', 'None')}{/if}
  </div>
  {#if rabbit}
    {#if extra}
      <div class="grid">
        {@render text('message_id', 'Message ID', 'None')}
        {@render text('correlation_id', 'Correlation ID', 'None')}
        {@render text('reply_to', 'Reply to', 'None')}
        {@render text('message_type', 'Type', 'None')}
      </div>
    {:else}
      <button type="button" class="btn small ghost show" onclick={() => (more = true)}>More properties</button>
    {/if}
  {/if}
{/if}

<style>
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(200px, 100%), 1fr)); gap: 0 12px; }
  .toggle { display: flex; gap: 10px; align-items: center; justify-content: space-between; font-size: var(--fs-m); color: var(--text); }
  .toggle p { margin: 2px 0 0; font-size: var(--fs-xs); line-height: 1.45; color: var(--text-dim); }
  .show { align-self: flex-start; }
  @media (max-width: 640px), (pointer: coarse) { .show, .grid input { min-block-size: 44px; } }
</style>
