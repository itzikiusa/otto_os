<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import { announceShown } from '../../lib/announce.svelte';

  interface Props {
    otpReason: 'first' | 'lapsed';
    extendSent: boolean;
    otpInput: string;
    otpInputEl: HTMLInputElement | null;
    otpError: string | null;
    otpBusy: boolean;
    extendBusy: boolean;
    onKeydown: (e: KeyboardEvent) => void;
    onSubmit: () => void;
    onExtend: () => void;
  }

  let {
    otpReason,
    extendSent,
    otpInput = $bindable(''),
    otpInputEl = $bindable<HTMLInputElement | null>(null),
    otpError,
    otpBusy,
    extendBusy,
    onKeydown,
    onSubmit,
    onExtend,
  }: Props = $props();
</script>

<div class="otp-card">
  <div class="otp-icon"><Icon name="mail" size={26} /></div>
  <h2>{otpReason === 'lapsed' ? 'Your access window ended' : 'Enter your access code'}</h2>
  <p>
    {#if otpReason === 'lapsed'}
      Re-send a code to the email this link was shared with, then enter it here to keep watching.
    {:else}
      A 6-digit code was emailed to you. Enter it below to open the shared session.
    {/if}
    {#if extendSent}
      <br /><strong>A fresh code has been sent.</strong>
    {/if}
  </p>
  <div class="otp-input-row">
    <input
      dir="ltr"
      class="otp-input"
      type="text"
      inputmode="numeric"
      pattern="[0-9]*"
      maxlength="6"
      placeholder="000000"
      autocomplete="one-time-code"
      bind:this={otpInputEl}
      bind:value={otpInput}
      onkeydown={onKeydown}
      aria-label="One-time access code"
    />
    <button class="btn primary" disabled={otpBusy || extendBusy} onclick={onSubmit}>
      {otpBusy ? 'Verifying…' : 'Verify'}
    </button>
  </div>
  {#if otpError}
    <p class="otp-error" use:announceShown={{ text: otpError, assertive: true }}>{otpError}</p>
  {/if}
  <div class="otp-extend-row">
    <span class="otp-dim">Code expired or not received?</span>
    <button class="otp-link" disabled={extendBusy || otpBusy} onclick={onExtend}>
      {extendBusy ? 'Sending…' : 'Re-send code'}
    </button>
  </div>
</div>

<style>
  .otp-card {
    margin: auto;
    max-inline-size: 400px;
    inline-size: 92vw;
    padding-block: 32px;
    padding-inline: 28px;
    border-radius: var(--radius-l);
    background: var(--surface);
    border: 1px solid var(--border);
    text-align: center;
    display: flex;
    flex-direction: column;
    gap: 12px;
    align-items: center;
  }
  .otp-icon {
    display: flex;
    justify-content: center;
    color: var(--accent-text);
  }
  .otp-card h2 {
    font-size: var(--fs-l);
    font-weight: 600;
    margin: 0;
    color: var(--text);
  }
  .otp-card p {
    font-size: var(--fs-m);
    color: var(--text-dim);
    margin: 0;
    line-height: 1.5;
  }
  .otp-dim {
    color: var(--text-dim);
  }
  .otp-input-row {
    display: flex;
    gap: 8px;
    inline-size: 100%;
    justify-content: center;
  }
  .otp-input {
    inline-size: 140px;
    text-align: center;
    font-size: var(--fs-2xl);
    font-family: var(--font-mono);
    letter-spacing: 0.18em; /* ui-guards: allow — one-time-code digits spaced for reading back */
    padding-block: 10px;
    padding-inline: 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    color: var(--text);
    transition: border-color var(--dur-fast);
  }
  .otp-input:focus {
    outline: none;
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .otp-error {
    font-size: var(--fs-s);
    color: var(--danger);
    margin: 0;
  }
  .otp-extend-row {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
    flex-wrap: wrap;
    justify-content: center;
  }
  .otp-link {
    border: none;
    background: transparent;
    color: var(--accent-text);
    font-size: var(--fs-s);
    cursor: pointer;
    padding-block: 2px;
    padding-inline: 4px;
    text-decoration: underline;
  }
  .otp-link:disabled {
    opacity: var(--disabled-opacity);
    cursor: not-allowed;
  }
  @media (max-height: 500px) {
    .otp-card {
      padding-block: 16px;
      padding-inline: 20px;
      gap: 8px;
    }
    .otp-input {
      padding-block: 6px;
      padding-inline: 10px;
    }
  }
</style>
