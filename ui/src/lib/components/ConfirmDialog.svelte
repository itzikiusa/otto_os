<script lang="ts">
  // Global confirmation / prompt dialog — mounted once in App. Driven by
  // `confirmer`. In prompt mode it shows a text input (native prompt() is a
  // no-op in the Tauri webview).
  import { announceShown } from '../announce.svelte';
  import Modal from './Modal.svelte';
  import PathField from './PathField.svelte';
  import Icon from './Icon.svelte';
  import { confirmer } from '../confirm.svelte';

  let inputEl: HTMLInputElement | null = $state(null);
  let showSecret = $state(false);

  // Auto-select prefilled initial value on open (fixes rename UX app-wide) and
  // reset secret visibility between openings.
  $effect(() => {
    if (!confirmer.open) {
      showSecret = false;
      return;
    }
    showSecret = false;
    if (confirmer.isPrompt) {
      queueMicrotask(() => {
        if (inputEl && inputEl.value) inputEl.select();
      });
    }
  });

  const mustMatchMatched = $derived(
    Boolean(confirmer.mustMatch) && confirmer.inputValue.trim() === confirmer.mustMatch,
  );
  const mustMatchPrefix = $derived.by(() => {
    const target = confirmer.mustMatch ?? '';
    if (!target) return 0;
    const v = confirmer.inputValue.trim();
    let n = 0;
    while (n < v.length && n < target.length && v[n] === target[n]) n++;
    return n;
  });

  function onPrimary(): void {
    if (confirmer.isPrompt) confirmer.submit();
    else confirmer.resolve(true);
  }
</script>

{#if confirmer.open}
  <Modal title={confirmer.title} onclose={() => confirmer.dismiss()} width={400}>
    {#if confirmer.message}<p class="cf-msg" dir="auto">{confirmer.message}</p>{/if}
    {#if confirmer.detail}
      <div class="cf-detail">
        <strong dir="auto">{confirmer.detail.label}</strong>
        <blockquote dir="auto">{confirmer.detail.text}</blockquote>
        <p dir="auto">{confirmer.detail.audience}</p>
      </div>
    {/if}
    {#if confirmer.isPrompt}
      {#snippet promptInput()}
      <div class="cf-input-wrap">
        <input dir="auto"
          bind:this={inputEl}
          class="input cf-input"
          class:has-toggle={confirmer.secret}
          aria-label={confirmer.message || confirmer.title}
          aria-invalid={confirmer.inputError ? 'true' : undefined}
          aria-describedby={confirmer.inputError ? 'cf-input-error' : undefined}
          type={confirmer.secret && !showSecret ? 'password' : 'text'}
          autocomplete={confirmer.secret ? 'off' : undefined}
          bind:value={confirmer.inputValue}
          oninput={() => (confirmer.inputError = '')}
          placeholder={confirmer.placeholder}
          data-autofocus
          spellcheck="false"
          onkeydown={(e) => {
            if (e.isComposing || e.keyCode === 229) return;
            if (e.key === 'Enter') {
              e.preventDefault();
              confirmer.submit();
            } else if (e.key === 'Escape') {
              e.preventDefault();
              confirmer.dismiss();
            }
          }}
        />
        {#if confirmer.secret}
          <button
            type="button"
            class="icon-btn cf-secret-toggle"
            aria-label={showSecret ? 'Hide value' : 'Show value'}
            title={showSecret ? 'Hide value' : 'Show value'}
            aria-pressed={showSecret}
            onclick={() => {
              showSecret = !showSecret;
              inputEl?.focus({ preventScroll: true });
            }}
          >
            <Icon name={showSecret ? 'eyeOff' : 'eye'} size={13} />
          </button>
        {/if}
      </div>
      {/snippet}
      {#if confirmer.browseFolder}
        <PathField bind:value={confirmer.inputValue}>{@render promptInput()}</PathField>
      {:else}{@render promptInput()}{/if}
      {#if confirmer.mustMatch}
        <p class="cf-match" class:matched={mustMatchMatched}>
          {#if mustMatchMatched}
            <Icon name="check" size={12} /> Matches “{confirmer.mustMatch}”
          {:else}
            Type “{confirmer.mustMatch}” ({mustMatchPrefix}/{confirmer.mustMatch.length})
          {/if}
        </p>
      {/if}
      {#if confirmer.inputError}
        <p class="field-error" id="cf-input-error" use:announceShown={{ text: confirmer.inputError, assertive: true }}>{confirmer.inputError}</p>
      {/if}
    {/if}
    {#if (confirmer.choices || confirmer.isPrompt) && confirmer.checkboxLabel}
      <label class="cf-remember">
        <input type="checkbox" bind:checked={confirmer.checkboxChecked} />
        {confirmer.checkboxLabel}
      </label>
    {/if}
    {#snippet footer()}
      <button class="btn" onclick={() => confirmer.dismiss()}>{confirmer.cancelLabel}</button>
      {#if confirmer.choices}
        {#each confirmer.choices as opt (opt.value)}
          <button
            class="btn"
            class:primary={opt.kind === 'primary'}
            class:danger-solid={opt.kind === 'danger'}
            data-autofocus={opt.kind === 'primary' ? '' : undefined}
            onclick={() => confirmer.pick(opt.value)}
          >
            {opt.label}
          </button>
        {/each}
      {:else}
        <!-- The default button (Return) is the primary action — except for a
             destructive one, where focus stays on Cancel (macOS HIG), so a
             reflexive Return never deletes. -->
        <button
          class="btn"
          class:primary={!confirmer.danger}
          class:danger-solid={confirmer.danger}
          data-autofocus={confirmer.danger ? undefined : ''}
          disabled={confirmer.isPrompt && !!confirmer.mustMatch && confirmer.inputValue.trim() !== confirmer.mustMatch}
          onclick={onPrimary}
        >
          {confirmer.confirmLabel}
        </button>
      {/if}
    {/snippet}
  </Modal>
{/if}

<style>
  .cf-detail { display: grid; gap: var(--sp-2); overflow-wrap: anywhere; }
  .cf-detail blockquote {
    margin: 0;
    padding: var(--sp-3);
    background: var(--surface-2);
    border-radius: var(--radius-s);
    white-space: pre-wrap;
    user-select: text;
  }
  .cf-detail p { margin: 0; color: var(--text-dim); }
  .cf-msg {
    margin: 2px 0 4px;
    font-size: var(--fs-m);
    line-height: 1.5;
    color: var(--text);
    white-space: pre-wrap;
    /* Paths / ids / branch names have no break points. */
    overflow-wrap: anywhere;
  }
  .cf-input-wrap {
    position: relative;
    display: flex;
    align-items: center;
    margin-top: 4px;
  }
  .cf-input {
    width: 100%;
    margin-top: 0;
  }
  .cf-input.has-toggle {
    padding-inline-end: 32px;
  }
  .cf-secret-toggle {
    position: absolute;
    inset-inline-end: 4px;
  }
  .cf-match {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    margin: 4px 0 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .cf-match.matched {
    color: var(--success);
  }
  .field-error {
    margin: 4px 0 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }
  .cf-remember {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin-top: 8px;
    font-size: var(--fs-s);
    color: var(--text-dim);
    cursor: pointer;
    user-select: none;
  }
</style>
