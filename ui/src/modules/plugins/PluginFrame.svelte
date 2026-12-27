<script lang="ts">
  // Hosts a runtime plugin's UI in an iframe served by the daemon at
  // /plugins/<slug>/ui/. After load, we hand the iframe its API base + bearer
  // token + theme via postMessage (the plugin SDK listens for `otto:init`),
  // then re-sends the theme as `otto:theme` whenever the appearance changes.
  //
  // Keyboard chords: an focused iframe swallows keydown, so global shell
  // shortcuts (⌘⇧←, ⌘K …) die inside plugin pages. Plugins forward
  // modifier-chords back as `otto:keydown` messages; we re-dispatch them as
  // synthetic window keydowns so the shell's shortcut handlers fire normally.
  //
  // Load states: the UI entry is probed before the iframe mounts, so a
  // disabled/uninstalled plugin (404) or an unreachable daemon renders an
  // inline "Couldn’t load" + Retry instead of an empty/raw daemon page in the
  // frame; a skeleton covers the frame until it fires `load`.
  import { untrack } from 'svelte';
  import { api, baseUrl, getToken } from '../../lib/api/client';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { reducedMotion } from '../../lib/motion';
  import { agentProviders } from '../../lib/providers';
  import { plugins } from '../../lib/stores/plugins.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { router } from '../../lib/router.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { pluginContentMounted, pluginFrameAction, pluginSlugOk, postPluginInit } from './pluginFrame';

  let { slug }: { slug: string } = $props();
  const pageActive = usePageActive();

  function resolveOrigin(raw: string): string {
    try { return new URL(raw).origin; }
    catch { return typeof location !== 'undefined' ? location.origin : ''; }
  }
  const origin = resolveOrigin(baseUrl());
  /** Display name: the manifest name once the nav list has it, else the slug. */
  const name = $derived(plugins.get(slug)?.name ?? slug);
  /** Plugin slugs are plain identifiers. Anything else (`..`, `/`, `%2e`) is
   *  never interpolated into a URL nor sent `otto:init` (pluginFrame.ts). */
  const slugOk = $derived(pluginSlugOk(slug));
  const src = $derived(`${origin}/plugins/${encodeURIComponent(slug)}/ui/`);
  let frame = $state<HTMLIFrameElement | undefined>();

  // 'missing' = the daemon has no UI for this slug (disabled, uninstalled or
  // UI-less) — not a failure to retry, so it gets an empty state with a way
  // to the plugin settings instead of "Couldn’t load" + Retry.
  // 'stopped' = the page is served but its service (sidecar) is down, so
  // every call it makes would 502: say so, with Start again for an admin.
  let probe = $state<'loading' | 'ok' | 'error' | 'missing' | 'stopped'>('loading');
  let starting = $state(false);
  let probeError = $state<string | null>(null);
  let frameLoaded = $state(false);
  let appReady = $state(false);
  let probeSeq = 0;
  let probeAbort: AbortController | null = null;
  let bootTimer: ReturnType<typeof setTimeout> | null = null;

  const PROBE_TIMEOUT_MS = 8000;
  const BOOT_TIMEOUT_MS = 6000;

  function clearBootTimer(): void {
    if (bootTimer) {
      clearTimeout(bootTimer);
      bootTimer = null;
    }
  }

  async function probeUrl(url: string, signal: AbortSignal): Promise<Response> {
    // HEAD (V8): the probe only needs the status; a GET downloaded the whole
    // entry once here and again when the iframe loaded it. Axum answers HEAD
    // on GET routes; anything that refuses it (405) falls back to a GET.
    const r = await fetch(url, { method: 'HEAD', cache: 'no-store', signal });
    if (r.status === 405 || r.status === 501) return fetch(url, { cache: 'no-store', signal });
    return r;
  }

  async function check(forceRefresh = false): Promise<void> {
    const seq = ++probeSeq;
    const url = src;
    probeAbort?.abort();
    const ctrl = new AbortController();
    probeAbort = ctrl;
    const timer = setTimeout(() => ctrl.abort(new DOMException('Plugin page probe timed out', 'TimeoutError')), PROBE_TIMEOUT_MS);
    clearBootTimer();
    frameLoaded = false;
    appReady = false;
    if (!slugOk) {
      clearTimeout(timer);
      probeError = null;
      probe = 'missing';
      return;
    }
    const cached = plugins.get(slug);
    const statusPromise = plugins.load();
    if (!forceRefresh && cached?.running === false) {
      clearTimeout(timer);
      probeError = null;
      probe = 'stopped';
      void statusPromise;
      return;
    }
    probe = 'loading';
    try {
      const r = cached && !forceRefresh
        ? await probeUrl(url, ctrl.signal)
        : (await Promise.all([probeUrl(url, ctrl.signal), statusPromise]))[0];
      if (seq !== probeSeq) return;
      if (r.ok) {
        probeError = null;
        probe = plugins.get(slug)?.running === false ? 'stopped' : 'ok';
        return;
      }
      if (r.status === 404) {
        probeError = null;
        probe = 'missing';
        return;
      }
      probeError = `Otto answered ${r.status} for the plugin’s page. Try again, or check the plugin’s health in Settings → Plugins.`;
      probe = 'error';
    } catch (e) {
      if (seq !== probeSeq) return;
      probeError = loadErrorText(e);
      probe = 'error';
    } finally {
      clearTimeout(timer);
      if (probeAbort === ctrl) probeAbort = null;
    }
  }

  $effect(() => {
    void src;
    untrack(() => void check());
    return () => {
      probeSeq++;
      probeAbort?.abort();
      probeAbort = null;
      clearBootTimer();
    };
  });

  // Observe helper process exit, external recovery, and disable/removal while open.
  const pluginEntry = $derived(plugins.get(slug));
  $effect(() => {
    if (probe === 'ok' && pluginEntry && pluginEntry.running === false) {
      probe = 'stopped';
      probeError = null;
      frameLoaded = false;
      appReady = false;
    } else if (probe === 'stopped' && pluginEntry?.running === true) {
      untrack(() => void check(true));
    }
  });
  $effect(() => {
    if (!slugOk || (probe !== 'ok' && probe !== 'stopped')) return;
    const p = pagePollWhileVisible(
      async (signal) => {
        await plugins.load();
        if (signal.aborted) return true;
        const cur = plugins.get(slug);
        if (!cur) {
          // Confirm absence via HEAD/GET probe so a transient list error never tears down the frame.
          try {
            const r = await probeUrl(src, signal);
            if (!signal.aborted && r.status === 404) {
              probe = 'missing';
              probeError = null;
              frameLoaded = false;
              appReady = false;
            }
          } catch { /* ignore transient probe error */ }
          return true;
        }
        if (probe === 'ok' && cur.running === false) {
          probe = 'stopped';
          frameLoaded = false;
          appReady = false;
        } else if (probe === 'stopped' && cur.running === true) {
          void check(true);
        }
        return true;
      },
      { ms: 15_000, immediate: false },
      pageActive,
    );
    return () => p.stop();
  });

  /** Admin: start the stopped service again (re-runs enable), then re-probe. */
  async function startAgain(): Promise<void> {
    if (starting) return;
    starting = true;
    try {
      await api.post(`/plugin-admin/${encodeURIComponent(slug)}/enable`);
      await check(true);
    } catch (e) {
      probeError = loadErrorText(e);
    } finally {
      starting = false;
    }
  }

  const emptyMeta = $derived.by(() => {
    if (probe === 'stopped') {
      return auth.isRoot
        ? {
            title: `${name}’s service stopped`,
            body: probeError ?? 'Its page is here, but the service behind it isn’t running, so nothing in it would work. Restart it, or check its logs in Settings → Plugins.',
            actionLabel: starting ? 'Restarting…' : 'Restart service',
            actionIcon: 'refresh' as const,
            onaction: () => void startAgain(),
            showCheckAgain: true,
          }
        : {
            title: `${name}’s service stopped`,
            body: 'Its page is here, but the service behind it isn’t running. Ask an Otto admin to restart it in Settings → Plugins.',
            actionLabel: 'Check again',
            actionIcon: 'refresh' as const,
            onaction: () => void check(true),
            showCheckAgain: false,
          };
    }
    if (probe === 'missing') {
      return auth.isRoot
        ? {
            title: `${name} isn’t available`,
            body: 'It’s disabled, uninstalled, or ships no page of its own. Enable or reinstall it in Settings → Plugins.',
            actionLabel: 'Open plugin settings',
            actionIcon: 'gear' as const,
            onaction: () => router.go('settings/plugins'),
            showCheckAgain: false,
          }
        : {
            title: `${name} isn’t available`,
            body: 'It’s disabled, uninstalled, or ships no page of its own. Ask an Otto admin to enable it.',
            actionLabel: undefined,
            actionIcon: undefined,
            onaction: undefined,
            showCheckAgain: false,
          };
    }
    return null;
  });

  const THEME_KEYS = [
    'bg', 'surface', 'surface-2', 'surface-3', 'hover', 'text', 'text-dim', 'border',
    'accent', 'accent-solid', 'accent-contrast', 'accent-text', 'accent-soft',
    'danger', 'danger-soft', 'warning', 'warning-soft', 'success', 'success-soft',
    'info', 'info-soft', 'radius-s', 'radius-m', 'font-ui', 'font-mono',
    'fs-xs', 'fs-s', 'fs-m', 'fs-l',
  ] as const;
  let cachedThemeKey = '';
  let cachedThemeVars: Record<string, string> = {};

  function themeKey(): string {
    return [ui.theme, ui.resolvedScheme, ui.accent, ui.look.id, ui.palette, ui.corners].join('|');
  }

  function themeVars(): Record<string, string> {
    const key = themeKey();
    if (key === cachedThemeKey) return cachedThemeVars;
    const cs = getComputedStyle(document.documentElement);
    const out: Record<string, string> = {};
    for (let i = 0; i < THEME_KEYS.length; i++) {
      const v = `--${THEME_KEYS[i]}`;
      out[v] = cs.getPropertyValue(v).trim();
    }
    cachedThemeKey = key;
    cachedThemeVars = out;
    return out;
  }

  function relayKey(init: KeyboardEventInit) {
    window.dispatchEvent(new KeyboardEvent('keydown', { ...init, bubbles: true, cancelable: true }));
  }

  function postTheme(type: 'otto:init' | 'otto:theme', extra?: Record<string, unknown>) {
    const dir = ui.direction || document.documentElement.dir || 'ltr';
    try {
      if (frame?.contentDocument?.documentElement) frame.contentDocument.documentElement.dir = dir;
    } catch { /* cross-origin */ }
    frame?.contentWindow?.postMessage(
      {
        type,
        theme: themeVars(),
        themeName: ui.theme,
        scheme: ui.resolvedScheme,
        dir,
        reducedMotion: reducedMotion(),
        ...extra,
      },
      origin,
    );
  }

  let frameKeyAbort: AbortController | null = null;
  $effect(() => () => {
    frameKeyAbort?.abort();
    frameKeyAbort = null;
  });

  function markAppReady(): void {
    appReady = true;
    clearBootTimer();
  }

  function frameHasMountedContent(): boolean {
    return pluginContentMounted(frame, origin !== location.origin);
  }

  function onload() {
    frameLoaded = true;
    frameKeyAbort?.abort();
    frameKeyAbort = null;
    clearBootTimer();
    if (!slugOk) return;
    try {
      const controller = new AbortController();
      frameKeyAbort = controller;
      frame?.contentWindow?.addEventListener(
        'keydown',
        (e: KeyboardEvent) => {
          if (e.key === 'Escape' && !e.defaultPrevented) relayKey({ key: 'Escape' });
        },
        { signal: controller.signal },
      );
      frame?.contentWindow?.addEventListener(
        'error',
        () => {
          if (!appReady && !frameHasMountedContent()) {
            clearBootTimer();
            probeError = `Couldn’t initialize ${name}’s page.`;
            probe = 'error';
          }
        },
        { signal: controller.signal },
      );
    } catch { /* cross-origin */ }
    postPluginInit(slug, (extra) => postTheme('otto:init', extra), {
      baseUrl: baseUrl(),
      token: getToken(),
      providers: agentProviders(),
    });
    if (frameHasMountedContent()) {
      markAppReady();
    } else {
      const seq = probeSeq;
      bootTimer = setTimeout(() => {
        if (seq !== probeSeq || appReady) return;
        if (frameHasMountedContent()) {
          markAppReady();
        } else {
          probeError = `${name}’s page loaded but did not finish starting.`;
          probe = 'error';
        }
      }, BOOT_TIMEOUT_MS);
    }
  }

  $effect(() => {
    void themeKey();
    void ui.direction;
    if (!frameLoaded) return;
    untrack(() => postTheme('otto:theme'));
  });

  function onMessage(ev: MessageEvent) {
    if (ev.origin !== origin) return;
    const action = pluginFrameAction(ev, frame?.contentWindow);
    if (action?.kind === 'ready') {
      markAppReady();
    } else if (action?.kind === 'focus-leave') {
      document.querySelector<HTMLElement>('.plugin-page .icon-btn')?.focus();
    } else if (action?.kind === 'keydown') {
      relayKey(action.init);
    }
  }
</script>

<svelte:window onmessage={onMessage} />

<!-- Same chrome as every built-in module: the plugin's name in the shared
     header bar, its own UI below. -->
<div class="plugin-page">
  <PageHeader title={name}>
    {#snippet actions()}
      {#if probe === 'ok'}
        <!-- A plugin page can wedge or go stale like any web page: restart it
             in place (re-probes, reloads the frame, re-sends otto:init). -->
        <button class="icon-btn" data-icon="refresh" onclick={() => void check(true)} aria-label="Reload {name} page" title="Reload {name} page">
          <Icon name="refresh" size={14} />
        </button>
      {/if}
      <!-- Not while the page is missing: its empty state already offers it. -->
      {#if auth.isRoot && probe !== 'missing'}
        <button class="icon-btn" data-icon="gear" data-overflow="-1" onclick={() => router.go('settings/plugins')} aria-label="Plugin settings" title="Plugin settings">
          <Icon name="gear" size={14} />
        </button>
      {/if}
    {/snippet}
  </PageHeader>
  {#if probe === 'ok'}
    <div class="pf-host">
      <iframe
        bind:this={frame}
        title={`${name} plugin`}
        data-plugin={slug}
        {src}
        onload={onload}
        allow="clipboard-write"
      ></iframe>
      {#if !appReady}
        <div class="pf-loading"><LoadState what={name} variant="page" loading empty /></div>
      {/if}
    </div>
  {:else if emptyMeta}
    {#await import('../../lib/components/EmptyState.svelte')}
      <LoadState what={name} variant="page" loading empty />
    {:then { default: EmptyState }}
      <EmptyState
        variant="page"
        icon="box"
        title={emptyMeta.title}
        body={emptyMeta.body}
        actionLabel={emptyMeta.actionLabel}
        actionIcon={emptyMeta.actionIcon}
        onaction={emptyMeta.onaction}
      >
        {#if emptyMeta.showCheckAgain}
          <button class="btn ghost" disabled={starting} onclick={() => void check(true)}>Check again</button>
        {/if}
      </EmptyState>
    {:catch}
      <LoadState what={name} variant="page" error={emptyMeta.body} empty onretry={() => void check(true)} />
    {/await}
  {:else}
    <LoadState
      what={name}
      variant="page"
      loading={probe === 'loading'}
      error={probeError}
      empty
      onretry={() => void check(true)}
    />
  {/if}
</div>

<style>
  .plugin-page {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .pf-host {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
  }
  iframe {
    flex: 1;
    min-height: 0;
    width: 100%;
    border: 0;
    display: block;
    background: var(--bg);
  }
  .pf-loading {
    position: absolute;
    inset: 0;
    background: var(--bg);
  }
</style>
