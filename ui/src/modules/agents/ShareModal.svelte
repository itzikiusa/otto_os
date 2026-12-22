<script lang="ts">
  // "Share this session" modal: mint a scoped share link (viewer or editor,
  // with a fixed TTL), display the URL + a QR code for phone hand-off, and
  // list/revoke existing active shares for the session.
  // Task 7.5: adds recipient email + duration (≤12h) for OTP-gated shares and
  // shows a hint when the owner has no verified email sender.
  import { onDestroy, onMount } from 'svelte';
  import { toastError } from '../../lib/toastError';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { api } from '../../lib/api/client';
  import type { CreateShareReq, CreateShareResp, LiveResourceKind, ShareInfo, EmailSenderResp } from '../../lib/api/types';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { confirmOutward } from '../../lib/confirmOutward';
  import { router } from '../../lib/router.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';

  interface Props {
    sessionId: string;
    onclose: () => void;
  }
  let { sessionId, onclose }: Props = $props();

  // ── form state ──────────────────────────────────────────────────────────────
  let role = $state<'viewer' | 'editor'>('viewer');
  let ttlSecs = $state(3600);
  let label = $state('');
  /** Recipient email for OTP-gated shares (Task 7.5). Empty = no OTP gate. */
  let recipientEmail = $state('');
  /** Duration in seconds for OTP-gated shares; capped at 43200 (12h). */
  let durationSecs = $state(3600);

  // ── email sender state (needed to warn when no verified sender exists) ────────
  let emailSender = $state.raw<EmailSenderResp | null>(null);
  let emailSenderLoading = $state(true);

  // ── minted-link state (shown after POST) ────────────────────────────────────
  let mintedUrl = $state<string | null>(null);
  /** Whether another device can open the minted link (false ⇒ loopback-only:
   *  no Public link domain and no network listener — S20-01). */
  let mintedRemote = $state(true);
  /** `lan`: the link is the LAN listener (same Wi-Fi only, self-signed
   *  certificate) — S20-303. */
  let mintedLan = $state(false);
  /** Which share the URL/QR panel shows — revoking ANOTHER link keeps it. */
  let mintedShareId: string | null = null;
  let mintedRole = $state<'viewer' | 'editor'>('viewer');
  let qrCanvas: HTMLCanvasElement | null = $state(null);

  // ── existing-shares state ────────────────────────────────────────────────────
  let shares = $state.raw<ShareInfo[]>([]);
  let sharesLoading = $state(false);
  const revokedIds = new Set<string>();
  /** Cause of the last failed list load; null = ok. A failed load must never read as "no shares". */
  let sharesError = $state<string | null>(null);

  // ── busy flags ────────────────────────────────────────────────────────────────
  let generating = $state(false);
  let revoking = $state.raw<Record<string, boolean>>({});
  let revokingAll = $state(false);
  let destroyed = false;
  let sharesAbort: AbortController | null = null;
  let emailAbort: AbortController | null = null;

  // ── fetch existing shares + email sender status on mount ───────────────────
  onMount(() => {
    void loadShares();
    void loadEmailSender();
  });
  useResourceSync({ kinds: ['share_link' as string as LiveResourceKind], ignoreOwn: true, refetch: () => loadShares(true) }); // made or revoked elsewhere

  onDestroy(() => {
    destroyed = true;
    sharesAbort?.abort();
    sharesAbort = null;
    emailAbort?.abort();
    emailAbort = null;
  });

  async function loadEmailSender(): Promise<void> {
    emailAbort?.abort();
    const ctl = new AbortController();
    emailAbort = ctl;
    emailSenderLoading = true;
    try {
      const resp = await api.get<EmailSenderResp>('/email-sender', ctl.signal);
      if (ctl.signal.aborted || destroyed) return;
      emailSender = resp;
    } catch {
      if (ctl.signal.aborted || destroyed) return;
      // Non-fatal: just hide the OTP hint.
      emailSender = null;
    } finally {
      if (!ctl.signal.aborted && !destroyed) emailSenderLoading = false;
      if (emailAbort === ctl) emailAbort = null;
    }
  }

  /** True when the owner has a working verified email sender. */
  const hasSender = $derived(emailSender?.verified === true);

  /** Derive whether the OTP branch is active (email field has content). */
  const isOtpShare = $derived(recipientEmail.trim() !== '');

  // `quiet`: behind the list — no loading state, and a failed read keeps it. During the first load it takes that load's place, state and all.
  async function loadShares(quiet = false): Promise<void> {
    if (sharesLoading) { if (!quiet) return; quiet = false; }
    const sid = sessionId;
    const ctl = typeof AbortController !== 'undefined' ? new AbortController() : null;
    if (ctl && typeof sharesAbort !== 'undefined') {
      sharesAbort?.abort();
      sharesAbort = ctl;
    }
    if (!quiet) { sharesLoading = true; sharesError = null; }
    const before = new Set(shares.map(s => s.id));
    try {
      const resp = await api.get<{ shares: ShareInfo[] }>(`/sessions/${encodeURIComponent(sid)}/shares`, ctl?.signal);
      if (ctl?.signal.aborted || (typeof destroyed === 'boolean' && destroyed) || sessionId !== sid) return;
      // Creation and revocation can finish while the initial read is in flight.
      const created = shares.filter(s => !before.has(s.id));
      const local = new Set(created.map(s => s.id));
      sharesError = null;
      shares = [...created, ...resp.shares.filter(s => !local.has(s.id) && !revokedIds.has(s.id))];
      if (mintedShareId && !shares.some(s => s.id === mintedShareId)) removeShare(mintedShareId);
    } catch (e) {
      if (quiet || ctl?.signal.aborted || (typeof destroyed === 'boolean' && destroyed) || sessionId !== sid) return;
      // Not fatal for minting a new link, but the list says it couldn't load.
      sharesError = loadErrorText(e);
    } finally {
      if (!ctl?.signal.aborted && !(typeof destroyed === 'boolean' && destroyed) && sessionId === sid) {
        sharesLoading = false;
      }
      if (ctl && typeof sharesAbort !== 'undefined' && sharesAbort === ctl) sharesAbort = null;
    }
  }

  // ── render QR code into the canvas whenever mintedUrl changes ───────────────
  $effect(() => {
    const url = mintedUrl;
    const canvas = qrCanvas;
    if (!url || !canvas) return;
    let aborted = false;
    void import('qrcode').then((mod) => {
      if (aborted || mintedUrl !== url || qrCanvas !== canvas) return;
      const qr = mod.default ?? mod;
      void qr.toCanvas(canvas, url, { width: 200, margin: 1, color: { dark: '#000000', light: '#ffffff' } });
    });
    return () => { aborted = true; };
  });

  // ── generate a new share link ────────────────────────────────────────────────
  async function generate(): Promise<void> {
    if (generating) return;
    const sid = sessionId;
    const mintedForRole = role;
    const email = recipientEmail.trim();
    const chosenTtl = ttlSecs;
    const chosenDuration = typeof durationSecs === 'number' ? durationSecs : 3600;
    const chosenLabel = label.trim() || undefined;
    // Every link is outward-facing (anyone with the URL can watch), so viewer
    // links confirm too — not only editor and emailed-code links.
    const windowLabel = (email ? DURATION_OPTIONS : TTL_OPTIONS).find(
      (o) => o.secs === (email ? chosenDuration : chosenTtl),
    )?.label;
    const expiry = windowLabel ? windowLabel.replace(' (max)', '') : 'the chosen time';
    const can = mintedForRole === 'editor' ? 'type commands into this terminal' : 'watch this terminal (read-only)';
    const ok = await confirmOutward({
      verb: email ? 'Send code' : mintedForRole === 'editor' ? 'Create editor link' : 'Create viewer link',
      title: email ? 'Send the access code?' : mintedForRole === 'editor' ? 'Create an editor link?' : 'Create a viewer link?',
      where: email
        ? `A share link for this session; a 6-digit code is emailed to ${email}`
        : 'A new share link for this session (anyone with the URL can open it)',
      what: `${mintedForRole === 'editor' ? 'Editor' : 'Viewer'} access — they can ${can}. Expires after ${expiry}; you can revoke it at any time.`,
      who: email ? `${email}, who must enter the code to attach.` : 'Anyone who gets the link.',
      danger: mintedForRole === 'editor',
    });
    if (!ok || generating || (typeof destroyed === 'boolean' && destroyed) || sessionId !== sid) return;
    generating = true;
    try {
      const body: CreateShareReq = {
        role: mintedForRole,
        // Plain share: use ttlSecs; OTP share: duration_secs governs the window.
        ...(email
          ? { recipient_email: email, duration_secs: Math.min(chosenDuration, 43200) }
          : { ttl_secs: chosenTtl }),
        label: chosenLabel,
      };
      const resp = await api.post<CreateShareResp>(
        `/sessions/${encodeURIComponent(sid)}/share`,
        body,
      );
      if ((typeof destroyed === 'boolean' && destroyed) || sessionId !== sid || revokedIds.has(resp.info.id)) return;
      mintedRole = mintedForRole;
      mintedUrl = resp.url;
      // Older daemons omit the flag — treat absence as reachable (old behaviour).
      mintedRemote = resp.reachable_remotely !== false;
      mintedLan = resp.reach === 'lan';
      mintedShareId = resp.info.id;
      // Optimistically prepend the new share to the list.
      shares = [resp.info, ...shares.filter(s => s.id !== resp.info.id)];
      toasts.success(
        'Share link created',
        email
          ? `A 6-digit code was emailed to ${email}. The recipient must enter it before attaching.`
          : mintedRemote
            ? 'Copy the URL or scan the QR code.'
            : 'This link only works on this Mac — see the note below.',
      );
    } catch (e) {
      if (!(typeof destroyed === 'boolean' && destroyed)) toastError('Couldn’t create share link', e);
    } finally {
      generating = false;
    }
  }

  // ── copy URL to clipboard ────────────────────────────────────────────────────
  async function copyUrl(): Promise<void> {
    if (!mintedUrl) return;
    try {
      await copyTextOrThrow(mintedUrl);
      toasts.success('Link copied', 'The share link is in your clipboard.');
    } catch {
      toasts.error('Couldn’t copy the link', 'The clipboard isn’t available here. Select the link and copy it manually.');
    }
  }

  // ── revoke a single share ────────────────────────────────────────────────────
  function removeShare(shareId: string): void {
    revokedIds.add(shareId);
    shares = shares.filter(s => s.id !== shareId);
    if (shareId === mintedShareId) {
      mintedUrl = null;
      mintedShareId = null;
    }
  }

  async function revoke(shareId: string): Promise<void> {
    if (revokingAll || revoking[shareId]) return;
    const ok = await confirmer.ask(
      'Revoke this share link? Guests attached through it are disconnected, and the link can’t be used again.',
      { title: 'Revoke share link', confirmLabel: 'Revoke link', danger: true },
    );
    if (!ok || revokingAll || revoking[shareId] || revokedIds.has(shareId)) return;
    revoking = { ...revoking, [shareId]: true };
    try {
      await api.del(`/auth/shares/${encodeURIComponent(shareId)}`);
      removeShare(shareId);
      toasts.success('Share revoked');
    } catch (e) {
      toastError('Couldn’t revoke the share link', e);
    } finally {
      const next = { ...revoking };
      delete next[shareId];
      revoking = next;
    }
  }

  // ── revoke all shares ────────────────────────────────────────────────────────
  // "Revoke all" sits under THIS session's list, so it revokes exactly those
  // links, one DELETE each. `POST /auth/shares/revoke-all` is caller-wide — it
  // silently killed the links of every OTHER session too.
  async function revokeAll(): Promise<void> {
    if (revokingAll || Object.keys(revoking).length || !shares.length) return;
    const targets = shares.map(s => s.id);
    const n = targets.length;
    const ok = await confirmer.ask(
      `Revoke ${n === 1 ? 'the share link' : `all ${n} share links`} for this session? Guests attached through ${n === 1 ? 'it' : 'them'} are disconnected, and ${n === 1 ? 'the link' : 'the links'} can’t be used again.`,
      { title: 'Revoke share links', confirmLabel: n === 1 ? 'Revoke link' : `Revoke ${n} links`, danger: true },
    );
    if (!ok || revokingAll || Object.keys(revoking).length) return;
    revokingAll = true;
    const failed: string[] = [];
    for (const id of targets) {
      if (revokedIds.has(id)) continue;
      try {
        await api.del(`/auth/shares/${encodeURIComponent(id)}`);
        removeShare(id);
      } catch (e) {
        failed.push(loadErrorText(e));
      }
    }
    if (failed.length === 0) {
      toasts.success('Share links revoked');
    } else {
      toasts.error('Some links were not revoked', `${failed.length} of ${n} failed: ${failed[0]}`);
    }
    revokingAll = false;
  }

  // ── helpers ───────────────────────────────────────────────────────────────────
  function fmtExpiry(expiresAt: string): string {
    const d = new Date(expiresAt);
    if (isNaN(d.getTime())) return expiresAt;
    const now = Date.now();
    const diff = d.getTime() - now;
    if (diff <= 0) return 'expired';
    const h = Math.floor(diff / 3_600_000);
    const m = Math.floor((diff % 3_600_000) / 60_000);
    if (h >= 24) return `expires in ~${Math.ceil(h / 24)}d`;
    if (h > 0) return `expires in ${h}h ${m}m`;
    return `expires in ${m}m`;
  }

  // Plain share TTL options (max 24h per base design).
  const TTL_OPTIONS = [
    { label: '1 hour', secs: 3600 },
    { label: '4 hours', secs: 14400 },
    { label: '12 hours', secs: 43200 },
    { label: '24 hours', secs: 86400 },
  ];

  // OTP-gated share duration options (hard max 12h per spec).
  const DURATION_OPTIONS = [
    { label: '30 minutes', secs: 1800 },
    { label: '1 hour', secs: 3600 },
    { label: '4 hours', secs: 14400 },
    { label: '12 hours (max)', secs: 43200 },
  ];
</script>

<Modal title="Share this session" width={500} {onclose}>
  <!-- ── Form ─────────────────────────────────────────────────────────── -->
  <div class="sm-body">
    <div class="sm-row">
      <label class="sm-label" for="sm-role">Permission</label>
      <select id="sm-role" class="sm-select" bind:value={role}>
        <option value="viewer">Viewer — read-only, can watch but not type</option>
        <option value="editor">Editor — can type commands in the terminal</option>
      </select>
    </div>

    <!-- ── OTP gate: recipient email ────────────────────────────────────── -->
    <div class="sm-row">
      <label class="sm-label" for="sm-recipient">
        Recipient email
        <span class="sm-optional">(optional — adds OTP email gate)</span>
      </label>
      {#if !emailSenderLoading && !hasSender}
        <div class="sm-sender-warn">
          <Icon name="warning" size={12} />
          No verified email sender.
          <a
            href="#/settings/sharing"
            onclick={(e) => { e.preventDefault(); onclose(); router.go('settings/sharing'); }}
          >
            Set one up in Settings → Sharing
          </a>
          before creating OTP-gated links.
        </div>
      {/if}
      <input dir="ltr"
        id="sm-recipient"
        class="sm-input"
        type="email"
        placeholder="guest@example.com — leave blank for a plain link"
        autocomplete="off"
        bind:value={recipientEmail}
        disabled={!hasSender && !emailSenderLoading}
        title={!hasSender && !emailSenderLoading ? 'Set up a verified email sender first (Settings → Sharing)' : undefined}
      />
    </div>

    <!-- Duration (only meaningful for OTP shares) ─────────────────────── -->
    {#if isOtpShare}
      <div class="sm-row">
        <label class="sm-label" for="sm-duration">Session window (max 12h)</label>
        <select id="sm-duration" class="sm-select" bind:value={durationSecs}>
          {#each DURATION_OPTIONS as opt (opt.secs)}
            <option value={opt.secs}>{opt.label}</option>
          {/each}
        </select>
        <span class="sm-note">
          How long the guest may stay attached after entering the code.
          Each extension re-starts this window.
        </span>
      </div>
    {:else}
      <div class="sm-row">
        <label class="sm-label" for="sm-ttl">Link expires after</label>
        <select id="sm-ttl" class="sm-select" bind:value={ttlSecs}>
          {#each TTL_OPTIONS as opt (opt.secs)}
            <option value={opt.secs}>{opt.label}</option>
          {/each}
        </select>
      </div>
    {/if}

    <div class="sm-row">
      <label class="sm-label" for="sm-label">Label (optional)</label>
      <input dir="auto"
        id="sm-label"
        class="sm-input"
        type="text"
        placeholder='e.g. "for Alice"'
        maxlength="80"
        bind:value={label}
      />
    </div>

    {#if isOtpShare && hasSender}
      <p class="sm-otp-note">
        <Icon name="mail" size={12} />
        The recipient will be emailed a 6-digit code they must enter before the
        terminal attaches. The code is locked to their address for the lifetime of the link.
      </p>
    {/if}

    <button class="btn primary sm-generate" disabled={generating} onclick={generate}>
      {generating ? 'Generating…' : role === 'editor' ? 'Create editor link' : 'Generate link'}
    </button>

    <!-- ── Minted link + QR ──────────────────────────────────────────── -->
    {#if mintedUrl && !generating}
      <div class="sm-result">
        <div class="sm-url-row">
          <span class="sm-url" title={mintedUrl}>{mintedUrl}</span>
          <button class="btn sm-copy" onclick={copyUrl} title="Copy to clipboard">
            <Icon name="fetch" size={13} />
            Copy
          </button>
        </div>

        {#if mintedRemote}
          <div class="sm-qr-wrap">
            <canvas bind:this={qrCanvas} class="sm-qr"></canvas>
            <p class="sm-qr-hint">Scan to open on your phone</p>
          </div>
          {#if mintedLan}
            <!-- The LAN listener: no public route, and its certificate is
                 Otto's own self-signed one. Say both up front. -->
            <p class="sm-role-note" role="note" data-testid="share-lan-only">
              <Icon name="info" size={12} />
              Works on your Wi-Fi only; your phone will warn about Otto’s self-signed certificate.
            </p>
          {/if}
        {:else}
          <!-- The origin is loopback (the desktop app always talks to 127.0.0.1):
               a phone scanning this would open ITSELF. Say so instead of a QR. -->
          <div class="sm-sender-warn sm-local-warn" role="note" data-testid="share-local-only">
            <Icon name="warning" size={12} />
            <span>
              This link only works on this Mac —
              <a
                href="#/settings/sharing"
                onclick={(e) => { e.preventDefault(); onclose(); router.go('settings/sharing'); }}
              >
                set a Public link domain
              </a>
              (or turn on the network listener) to share it.
            </span>
          </div>
        {/if}

        {#if mintedRole === 'viewer'}
          <p class="sm-role-note">
            <Icon name="eye" size={12} /> Read-only link — the guest can watch but not type.
          </p>
        {:else}
          <p class="sm-role-note editor">
            <Icon name="edit" size={12} /> Editor link — the guest can type commands.
          </p>
        {/if}
        {#if role !== mintedRole}
          <p class="sm-role-note" role="note">
            <Icon name="info" size={12} />
            This link stays {mintedRole === 'editor' ? 'an Editor' : 'a Read-only'} link — generate a new link to use {role === 'editor' ? 'Editor' : 'Viewer'} access.
          </p>
        {/if}
      </div>
    {/if}

    <!-- ── Active shares list ────────────────────────────────────────── -->
    <div class="sm-shares-head">
      <span class="sm-section-label">Active share links</span>
      <span class="sm-spacer"></span>
      {#if shares.length > 0}
        <button
          class="sm-link-btn danger"
          disabled={revokingAll || Object.keys(revoking).length > 0 || sharesLoading || !!sharesError}
          onclick={revokeAll}
        >
          {revokingAll ? 'Revoking…' : 'Revoke all'}
        </button>
      {/if}
    </div>

    <div class="sm-shares-list">
      {#if sharesLoading || sharesError}
        <LoadState what="share links" variant="compact" loading={sharesLoading} error={sharesError} empty={true} onretry={loadShares} />
      {/if}
      {#if !sharesLoading && !sharesError && shares.length === 0}
        <div class="sm-empty">No active share links for this session.</div>
      {:else}
        {#each shares as share (share.id)}
          <div class="sm-share-row">
            <div class="sm-share-info">
              <span class="sm-share-prefix">{share.token_prefix}…</span>
              {#if share.label}
                <span class="sm-share-label">{share.label}</span>
              {/if}
              <span class="sm-share-role" class:editor={share.role === 'editor'}>
                {share.role === 'editor' ? 'Can type' : 'View only'}
              </span>
            </div>
            <div class="sm-share-meta">
              <span
                class="sm-share-expiry"
                title={share.dormant
                  ? 'Window lapsed — the link holder can still request a new code until it is revoked'
                  : undefined}>{share.dormant ? 'dormant (revivable)' : fmtExpiry(share.expires_at)}</span
              >
              <button
                class="btn sm-revoke-btn"
                disabled={revokingAll || revoking[share.id]}
                onclick={() => revoke(share.id)}
                title="Revoke this link"
              >
                {revoking[share.id] ? '…' : 'Revoke'}
              </button>
            </div>
          </div>
        {/each}
      {/if}
    </div>
  </div>
</Modal>

<style>
  .sm-body {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  /* ── Form rows ── */
  .sm-row {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .sm-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .sm-optional {
    font-weight: 400;
    text-transform: none;
    letter-spacing: 0;
    font-style: italic;
  }
  .sm-sender-warn {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--warning);
    padding: 4px 0;
  }
  .sm-sender-warn a {
    color: var(--accent-text);
    text-decoration: underline;
    cursor: pointer;
  }
  .sm-local-warn {
    align-items: flex-start;
    line-height: 1.45;
  }
  .sm-note {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.45;
  }
  .sm-otp-note {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    background: color-mix(in srgb, var(--accent) 6%, var(--surface-2));
    border: 1px solid var(--accent-soft-strong);
    border-radius: var(--radius-s);
    padding: 8px 10px;
    margin: 0;
    line-height: 1.5;
  }
  .sm-select,
  .sm-input {
    width: 100%;
    box-sizing: border-box;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    color: var(--text);
    font-size: var(--fs-m);
    padding: 6px 10px;
    appearance: auto;
  }
  .sm-select:focus,
  .sm-input:focus {
    outline: none;
    border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong)
  }
  .sm-generate {
    align-self: flex-start;
    margin-top: 2px;
  }

  /* ── Minted result ── */
  .sm-result {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: color-mix(in srgb, var(--accent) 6%, var(--surface-2));
  }
  .sm-url-row {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .sm-url {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-xs);
    color: var(--accent-text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--font-mono);
  }
  .sm-copy {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-s);
    padding: 4px 10px;
  }
  .sm-qr-wrap {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
  }
  .sm-qr {
    border-radius: var(--radius-s);
    display: block;
  }
  .sm-qr-hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin: 0;
  }
  .sm-role-note {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin: 0;
  }
  .sm-role-note.editor {
    color: color-mix(in srgb, var(--warning) 80%, var(--text));
  }

  /* ── Shares section header ── */
  .sm-shares-head {
    display: flex;
    align-items: center;
    margin-top: 4px;
  }
  .sm-section-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .sm-spacer {
    flex: 1;
  }
  .sm-link-btn {
    border: none;
    background: transparent;
    font-size: var(--fs-s);
    cursor: pointer;
    padding: 2px 4px;
    border-radius: var(--radius-s);
    color: var(--accent-text);
  }
  .sm-link-btn:disabled {
    opacity: var(--disabled-opacity);
    cursor: not-allowed;
  }
  .sm-link-btn.danger {
    color: var(--danger);
  }
  .sm-link-btn.danger:hover:not(:disabled) {
    background: color-mix(in srgb, var(--danger) 12%, transparent);
  }

  /* ── Shares list ── */
  .sm-shares-list {
    display: flex;
    flex-direction: column;
    gap: 2px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 4px;
    max-height: 200px;
    overflow-y: auto;
  }
  .sm-empty {
    padding: 14px;
    text-align: center;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .sm-share-row {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
  }
  .sm-share-row:hover {
    background: var(--hover);
  }
  .sm-share-info {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: 1;
    min-width: 0;
    overflow: hidden;
  }
  .sm-share-prefix {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
    flex-shrink: 0;
  }
  .sm-share-label {
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sm-share-role {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 1px 4px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--text-dim) 15%, transparent);
    color: var(--text-dim);
  }
  .sm-share-role.editor {
    background: color-mix(in srgb, var(--warning) 18%, transparent);
    color: var(--warning);
  }
  .sm-share-meta {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-shrink: 0;
  }
  .sm-share-expiry {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .sm-revoke-btn {
    font-size: var(--fs-xs);
    padding: 2px 8px;
    color: var(--danger);
    border-color: color-mix(in srgb, var(--danger) 35%, transparent);
  }
  .sm-revoke-btn:hover:not(:disabled) {
    background: color-mix(in srgb, var(--danger) 10%, transparent);
  }
  .sm-revoke-btn:disabled {
    opacity: var(--disabled-opacity);
    cursor: not-allowed;
  }
</style>
