<script lang="ts">
  // The request's images and PDFs: chips with a preview, ✕, and the reason
  // for each file that was not taken. The page hands pasted and dropped
  // files to `take`.
  import type { PromptImage } from '../../../lib/api/types';
  import { bytesToBase64 } from '../../../lib/b64';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ACCEPT, attachRefusal, base64Bytes, MAX_FILES } from './newItemModel';

  let { files = $bindable(), disabled = false }: { files: PromptImage[]; disabled?: boolean } = $props();
  let refused = $state<string[]>([]);
  let input = $state<HTMLInputElement>();

  export async function take(list: Iterable<File>): Promise<void> {
    const why: string[] = [];
    for (const f of [...list]) {
      const no = attachRefusal(f, files);
      if (no) {
        why.push(no);
        continue;
      }
      try {
        const data = bytesToBase64(new Uint8Array(await f.arrayBuffer()));
        // Another file may have been taken while this one was read.
        const late = attachRefusal(f, files);
        if (late) why.push(late);
        else files = [...files, { mime: f.type, data_base64: data, name: f.name || (f.type === 'application/pdf' ? 'Pasted file.pdf' : 'Pasted image') }];
      } catch {
        why.push(`Couldn’t read ${f.name}. Check the file and try again.`);
      }
    }
    refused = why;
  }
  const size = (a: PromptImage): string => {
    const kb = base64Bytes(a.data_base64) / 1024;
    return kb < 1024 ? `${Math.max(1, Math.round(kb))} KB` : `${(kb / 1024).toFixed(1)} MB`;
  };
</script>

<div class="at">
  {#if files.length}
    <ul aria-label="Attached files" data-testid="factory-attachments">
      {#each files as a, i (i)}
        <li>
          {#if a.mime.startsWith('image/')}<img src="data:{a.mime};base64,{a.data_base64}" alt="" />{:else}<Icon name="file" size={16} />{/if}
          <span class="ellipsis" dir="auto" title={a.name}>{a.name}</span><span class="at-size">{size(a)}</span>
          <button type="button" class="icon-btn" {disabled} aria-label="Remove {a.name}" title="Remove" onclick={() => (files = files.filter((_, j) => j !== i))}><Icon name="x" size={12} /></button>
        </li>
      {/each}
    </ul>
  {/if}
  <div class="at-line">
    <input bind:this={input} type="file" accept={ACCEPT} multiple hidden data-testid="factory-file-input" onchange={(e) => { void take(e.currentTarget.files ?? []); e.currentTarget.value = ''; }} />
    <button type="button" class="btn small" disabled={disabled || files.length >= MAX_FILES} onclick={() => input?.click()}><Icon name="plus" size={12} />Add files…</button>
    <span class="at-hint">Paste or drop images and PDFs, up to {MAX_FILES}.</span>
  </div>
  {#each refused as r (r)}<p class="field-error" role="alert">{r}</p>{/each}
</div>

<style>
  .at {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-3);
  }
  li {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-3);
    max-inline-size: 260px;
    min-inline-size: 0;
    padding-block: var(--sp-2);
    padding-inline: var(--sp-3) var(--sp-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    font-size: var(--fs-s);
  }
  img {
    flex: none;
    inline-size: 24px;
    block-size: 24px;
    object-fit: cover;
    border-radius: var(--radius-s);
  }
  .at-size,
  .at-hint {
    flex: none;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .at-line {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-4);
  }
  .at-hint {
    flex: 1 1 auto;
  }
  p {
    margin: 0;
  }
</style>
