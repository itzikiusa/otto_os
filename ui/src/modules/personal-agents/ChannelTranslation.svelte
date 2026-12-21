<script lang="ts">
  import { translateLocally, type LocalTranslator } from './channelTranslation';
  import type { AgentRoomMessage } from '../../lib/api/types';
  let { messages, author }: { messages: AgentRoomMessage[]; author: (message: AgentRoomMessage) => string } = $props();
  const engine = (globalThis as typeof globalThis & { Translator?: LocalTranslator }).Translator;
  const languages = { en: 'English', he: 'Hebrew', ar: 'Arabic', es: 'Spanish', fr: 'French', de: 'German',
    it: 'Italian', pt: 'Portuguese', ru: 'Russian', ja: 'Japanese', zh: 'Chinese', ko: 'Korean', uk: 'Ukrainian' };
  let source = $state('en');
  let target = $state('es');
  let selected = $state('');
  let busy = $state(false);
  const message = $derived(messages.find(m => m.id === selected) ?? messages[messages.length - 1]);
  const key = $derived(JSON.stringify([message?.id, message?.text, source, target]));
  let result = $state<{key: string; text: string} | null>(null);
  async function translate() {
    if (!message || busy) return;
    const original = key;
    busy = true;
    result = null;
    try {
      const text = await translateLocally(engine, message.text, { sourceLanguage: source, targetLanguage: target });
      result = { key: original, text };
    } catch {
      result = { key: original, text: 'Translation unavailable. Choose another installed language pair or retry.' };
    } finally { busy = false; }
  }
</script>

{#if message}
  <details>
    <summary>Translate a message on this device</summary>
    {#if engine}
      <select class="input" aria-label="Original message" value={message.id} onchange={e => selected = e.currentTarget.value}>
        {#each messages as m (m.id)}<option value={m.id}>{author(m)} · {m.text.slice(0, 72)}</option>{/each}
      </select>
      <p dir="auto">{message.text}</p>
      <div>
        <select class="input" aria-label="Original language" bind:value={source}>
          {#each Object.entries(languages) as [code, language]}<option value={code}>{language}</option>{/each}
        </select>
        <span>to</span>
        <select class="input" aria-label="Translation language" bind:value={target}>
          {#each Object.entries(languages) as [code, language]}<option value={code}>{language}</option>{/each}
        </select>
        <button type="button" class="btn small" disabled={busy || source === target} onclick={translate}>{busy ? 'Translating…' : 'Translate'}</button>
      </div>
      {#if result?.key === key}<p dir="auto">{result.text}</p>{/if}
    {:else}
      <p>This browser does not support on-device translation. Messages stay here.</p>
    {/if}
  </details>
{/if}

<style>
  summary { cursor: pointer; padding-block: 6px; }
  select { max-inline-size: 100%; }
  div { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
  p { white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
