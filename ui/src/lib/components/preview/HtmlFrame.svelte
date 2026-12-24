<script lang="ts" module>
  import { SvelteSet } from 'svelte/reactivity';
  import { HTML_SCRIPTS_ON_KEY, nextHtmlScriptsOn, parseHtmlScriptsOn } from '../filePreviewKind';
  function readStored(): string[] {
    try {
      return parseHtmlScriptsOn(localStorage.getItem(HTML_SCRIPTS_ON_KEY));
    } catch {
      return [];
    }
  }
  /** Files whose preview may run their own scripts. Remembered per file (its
   *  absolute path) across reloads, so a page the person turned on doesn't go
   *  blank again on reopen; never-enabled files (agent-written ones too) stay
   *  OFF. An edit to the file keeps the choice — it runs sandboxed either way. */
  const scriptsOn = new SvelteSet<string>(readStored());
  function setScripts(path: string, on: boolean): void {
    if (on) scriptsOn.add(path);
    else scriptsOn.delete(path);
    try {
      localStorage.setItem(HTML_SCRIPTS_ON_KEY, JSON.stringify(nextHtmlScriptsOn(readStored(), path, on)));
    } catch {
      /* storage full / unavailable: the choice holds for this window session */
    }
  }
</script>

<script lang="ts">
  // An HTML file rendered in a sandboxed frame, the Workbench preview's policy
  // (lib/render/previewText.ts: a strict CSP meta in front of the page):
  //   • never `allow-same-origin` — the page is an opaque origin: it cannot read
  //     Otto's DOM, storage or API token, and never navigates the app;
  //   • scripts OFF by default; "Enable for this file" adds `allow-scripts` only
  //     (inline scripts; the CSP still blocks every network fetch) and loads
  //     the page through lib/render/isolatedPage.ts, where they can run;
  //   • relative files (images, CSS, JS next to the page) are not loaded — the
  //     bar says so rather than showing a silently broken page.
  // The frame keeps a white page (`color-scheme: light`): an HTML file's own
  // colours are its author's, whatever Otto's theme.
  import { buildHtmlPreviewDoc, htmlLooksEmpty, htmlUsesScripts } from '../../render/previewText';
  import { isolatedPage } from '../../render/isolatedPage';
  import { htmlSandboxFor } from '../filePreviewKind';

  interface Props {
    path: string;
    content: string;
    name: string;
    /** false: no bar and scripts always off (an agent's evidence snapshot). */
    controls?: boolean;
  }
  let { path, content, name, controls = true }: Props = $props();

  const scripts = $derived(controls && scriptsOn.has(path));
  const doc = $derived(buildHtmlPreviewDoc(content, { scripts, offline: !controls }));
  // Incident: a page that draws with script showed an empty pane and nothing
  // said why. With scripts off, say so — and offer the switch right there.
  const needsScripts = $derived(controls && !scripts && (htmlUsesScripts(content) || htmlLooksEmpty(content)));

  function toggleScripts(): void {
    setScripts(path, !scriptsOn.has(path));
  }
</script>

<div class="fp-html">
  {#if needsScripts}
    <div class="fp-html-notice" data-testid="file-preview-scripts-notice">
      <span>This page uses scripts, which are off. Turn scripts on to see it (sandboxed: no network, no access to Otto).</span>
      <button type="button" class="btn small" onclick={toggleScripts} data-testid="file-preview-scripts-notice-enable">Turn scripts on</button>
    </div>
  {/if}
  {#if controls}
    <div class="fp-html-bar" data-testid="file-preview-html-bar">
      <span class="fp-html-state">Scripts</span>
      <div class="fp-seg" role="group" aria-label="Run this page’s scripts" data-testid="file-preview-scripts-state" data-state={scripts ? 'on' : 'off'}>
        <button
          type="button"
          class="fp-seg-btn"
          class:active={!scripts}
          aria-pressed={!scripts}
          onclick={() => setScripts(path, false)}
          title="Don’t run this page’s scripts"
          data-testid="file-preview-scripts-off"
        >Off</button>
        <button
          type="button"
          class="fp-seg-btn"
          class:active={scripts}
          aria-pressed={scripts}
          onclick={() => setScripts(path, true)}
          title="Run this page’s inline scripts in the sandbox (no network, no access to Otto) — remembered for this file"
          data-testid="file-preview-scripts-toggle"
        >On</button>
      </div>
      <span>sandboxed · no network, no access to Otto</span>
      <span class="fp-html-note">Relative files (images, styles, scripts) aren’t loaded.</span>
    </div>
  {/if}
  <!-- A new frame per policy: a changed `sandbox` only applies on the next load. -->
  {#if scripts}
    {#key doc}
      <iframe
        class="fp-html-frame"
        sandbox={htmlSandboxFor(true)}
        referrerpolicy="no-referrer"
        title={`Preview of ${name}`}
        use:isolatedPage={{ page: doc }}
        data-testid="file-preview-html-frame"
      ></iframe>
    {/key}
  {:else}
    <iframe
      class="fp-html-frame"
      sandbox={htmlSandboxFor(false)}
      referrerpolicy="no-referrer"
      title={`Preview of ${name}`}
      srcdoc={doc}
      data-testid="file-preview-html-frame"
    ></iframe>
  {/if}
</div>

<style>
  .fp-html {
    display: flex;
    flex-direction: column;
    block-size: 100%;
    min-block-size: 0;
  }
  .fp-html-bar {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 8px;
    padding: 4px 10px;
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .fp-html-notice {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 8px;
    padding: 6px 10px;
    border-block-end: 1px solid var(--border);
    background: var(--warning-soft);
    color: var(--text);
    font-size: var(--fs-xs);
    flex-shrink: 0;
  }
  .fp-html-state {
    color: var(--text);
    font-weight: 500;
  }
  .fp-seg {
    display: inline-flex;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    overflow: hidden;
  }
  .fp-seg-btn {
    border: 0;
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    padding: 1px 8px;
    cursor: pointer;
  }
  .fp-seg-btn + .fp-seg-btn {
    border-inline-start: 1px solid var(--border);
  }
  .fp-seg-btn.active {
    background: var(--accent-soft);
    color: var(--accent-text);
    font-weight: 600;
  }
  .fp-seg-btn:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .fp-html-note {
    margin-inline-start: auto;
  }
  .fp-html-frame {
    display: block;
    flex: 1;
    inline-size: 100%;
    min-block-size: 240px;
    border: 0;
    /* The page's own colours: a browser-default white page in any Otto theme. */
    color-scheme: light;
    background: Canvas;
  }
</style>
