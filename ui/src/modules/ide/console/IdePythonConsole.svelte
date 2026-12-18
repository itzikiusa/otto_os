<script lang="ts">
  // The Python console dock tab (rc.7 should #5): run Python on the project's notebook
  // kernel, line by line or from a .py file's selection (Execute Selection in Python
  // Console), with the kernel's variables beside it. State lives in
  // ideConsoleState.svelte.ts, so switching dock tabs keeps the session.
  import Badge from '../../../lib/components/Badge.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import DetailPane from '../../../lib/components/side/DetailPane.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { normalizeNotebookOutputs } from '../editor/ideNotebookModel';
  import IdeNotebookOutputs from '../editor/IdeNotebookOutputs.svelte';
  import { ide } from '../ideStore.svelte';
  import { idePythonConsole as pc } from './ideConsoleState.svelte';

  let draft = $state('');
  let inputValue = $state('');
  let varsOpen = $state(false);
  let historyAt = $state(-1);
  let logEl = $state<HTMLDivElement>();
  let promptEl = $state<HTMLTextAreaElement>();

  const selected = $derived(pc.selected);
  const jupyter = $derived(selected?.kind === 'jupyter');
  const chip = $derived(jupyter && pc.status && pc.status.kernel_id === pc.kernelId ? pc.status.state : null);
  const chipTone = $derived(chip === 'dead' ? 'bad' : chip === 'busy' ? 'warn' : chip === 'idle' ? 'ok' : 'neutral');

  $effect(() => {
    void ide.target.root;
    pc.sync();
  });

  // Follow the newest output unless the person scrolled up to read.
  let stick = true;
  $effect(() => {
    void pc.entries;
    const el = logEl;
    if (el && stick) {
      const raf = requestAnimationFrame(() => el.scrollTo({ top: el.scrollHeight }));
      return () => cancelAnimationFrame(raf);
    }
  });

  async function submit(): Promise<void> {
    const code = draft;
    if (!code.trim()) return;
    historyAt = -1;
    draft = '';
    if (!(await pc.run(code)) && !draft) draft = code;
  }

  function recall(step: -1 | 1): boolean {
    const h = pc.history;
    if (!h.length) return false;
    const at = historyAt < 0 ? (step < 0 ? h.length - 1 : -1) : historyAt + step;
    if (at < 0 || at >= h.length) {
      if (step > 0 && historyAt >= 0) { historyAt = -1; draft = ''; return true; }
      return false;
    }
    historyAt = at;
    draft = h[at];
    return true;
  }

  function onKey(e: KeyboardEvent): void {
    const el = e.currentTarget as HTMLTextAreaElement;
    if (e.key === 'Enter' && !e.shiftKey && !e.altKey && !e.isComposing) {
      e.preventDefault();
      void submit();
    } else if (e.key === 'ArrowUp' && !el.value.slice(0, el.selectionStart).includes('\n')) {
      if (recall(-1)) e.preventDefault();
    } else if (e.key === 'ArrowDown' && !el.value.slice(el.selectionEnd).includes('\n')) {
      if (recall(1)) e.preventDefault();
    }
  }

  async function toggleVariables(): Promise<void> {
    varsOpen = !varsOpen;
    if (varsOpen) await pc.refreshVariables();
  }

  function openMore(e: MouseEvent): void {
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      { label: 'Clear console', icon: 'trash', disabled: pc.entries.length === 0, action: () => pc.clear() },
      { label: 'Stop kernel', icon: 'stop', disabled: !pc.status && pc.entries.length === 0, action: () => void pc.shutdown() },
    ], { align: 'end' });
  }
</script>

<div class="pc-root" data-testid="ide-python-console">
  <header class="pc-bar">
    <select
      class="input pc-kernel"
      aria-label="Console kernel"
      title={selected?.argv_preview ?? selected?.interpreter ?? 'Console kernel'}
      disabled={pc.kernelsLoading || pc.busy}
      value={pc.kernelId}
      onchange={(e) => pc.chooseKernel((e.currentTarget as HTMLSelectElement).value)}
      data-testid="ide-console-kernel"
    >
      {#if pc.kernels.length === 0}
        <option value="">{pc.kernelsLoading ? 'Finding kernels…' : 'No Python kernel'}</option>
      {:else}
        {#each pc.kernels as k (k.id)}
          <option value={k.id}>{k.display_name}</option>
        {/each}
      {/if}
    </select>
    {#if chip}
      <Badge tone={chipTone} variant="outline" dot label={chip} testid="ide-console-status" />
    {/if}
    <span class="pc-gap"></span>
    <button type="button" class="btn small ghost" disabled={!pc.busy} onclick={() => void pc.interrupt()} title="Interrupt the running code" aria-label="Interrupt">
      <Icon name="stop" size={12} /> Interrupt
    </button>
    <button type="button" class="btn small ghost" disabled={!selected || (pc.busy && !jupyter)} onclick={() => void pc.restart()} title="Restart the kernel (variables are lost)" aria-label="Restart kernel">
      <Icon name="refresh" size={12} /> Restart
    </button>
    <button type="button" class="btn small ghost" class:is-on={varsOpen} aria-pressed={varsOpen} onclick={() => void toggleVariables()} data-testid="ide-console-vars-toggle">
      Variables ({pc.variables.length})
    </button>
    <button type="button" class="icon-btn" onclick={openMore} aria-label="More console actions" title="More console actions" data-testid="ide-console-more">
      <Icon name="more" size={14} />
    </button>
  </header>

  {#if pc.error}
    <div class="pc-err" data-testid="ide-console-error">
      <LoadState what="the console" errorTitle="The console couldn’t run the code" error={pc.error} empty variant="compact" onretry={() => void pc.loadKernels()} />
    </div>
  {/if}

  <div class="pc-body">
    <div class="pc-main">
      <div class="pc-log" bind:this={logEl} onscroll={() => { if (logEl) stick = logEl.scrollHeight - logEl.scrollTop - logEl.clientHeight < 80; }} data-testid="ide-console-log">
        {#if pc.entries.length === 0}
          <EmptyState headingLevel={3} icon="code" title="Python console" body="Type Python below and press ⏎ to run it on this project’s kernel (⇧⏎ adds a line). In a .py file, choose Execute Selection in Python Console." />
        {:else}
          {#each pc.entries as e (e.id)}
            {@const outs = normalizeNotebookOutputs(e.outputs)}
            <section class="pc-entry" data-testid="ide-console-entry">
              <pre class="pc-in"><span class="pc-count">In [{e.running ? '*' : (e.count ?? ' ')}]:</span> {e.code}</pre>
              {#if outs.length > 0 || (e.running && pc.inputReq)}
                <IdeNotebookOutputs outputs={outs} cellIndex={e.id} cellId={`console-${e.id}`} input={e.running ? pc.inputReq : null} bind:inputValue onsubmitinput={() => { const v = inputValue; inputValue = ''; void pc.sendInput(v); }} />
              {/if}
            </section>
          {/each}
        {/if}
      </div>
      <div class="pc-prompt">
        <span class="pc-ps" aria-hidden="true">&gt;&gt;&gt;</span>
        <textarea
          bind:this={promptEl}
          bind:value={draft}
          class="pc-input"
          dir="ltr"
          rows={Math.min(8, draft.split('\n').length)}
          spellcheck="false"
          aria-label="Python code to run"
          placeholder={ide.hasTarget ? 'print("hello")' : 'Open a project first'}
          disabled={!ide.hasTarget}
          onkeydown={onKey}
          data-testid="ide-console-input"
        ></textarea>
        <button type="button" class="btn small primary" disabled={!draft.trim() || pc.busy} onclick={() => void submit()} data-testid="ide-console-run">
          <Icon name="play" size={12} /> Run
        </button>
      </div>
    </div>

    <DetailPane module="ide" pane="consoleVars" title="Variables" open={varsOpen} onclose={() => (varsOpen = false)} testid="ide-console-vars">
      {#if pc.variables.length === 0}
        <EmptyState headingLevel={3} icon="code" title="No variables yet" body="Run code to see the kernel’s variables, DataFrame shapes and tensor sizes." />
      {:else}
        <div class="pc-vars">
          {#each pc.variables as v (v.name)}
            <div class="pc-var" data-testid="ide-console-var">
              <div class="pc-var-top">
                <code class="pc-var-name">{v.name}</code>
                <span class="pc-var-type">{v.var_type}{v.shape ? ` (${v.shape})` : ''}</span>
              </div>
              <code class="pc-var-prev">{v.preview}</code>
            </div>
          {/each}
        </div>
      {/if}
    </DetailPane>
  </div>
</div>

<style>
  .pc-root { display: flex; flex-direction: column; flex: 1; min-block-size: 0; background: var(--surface); }
  .pc-bar { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 4px 8px; border-block-end: 1px solid var(--border); }
  .pc-kernel { max-inline-size: 260px; min-inline-size: 0; font-size: var(--fs-xs); font-family: var(--font-mono); }
  .pc-gap { flex: 1; }
  .pc-err { padding-inline: 8px; }
  .pc-body { display: flex; flex: 1; min-block-size: 0; overflow: hidden; }
  .pc-main { display: flex; flex-direction: column; flex: 1; min-inline-size: 0; }
  .pc-log { flex: 1; min-block-size: 0; overflow-y: auto; padding: 8px 10px; display: flex; flex-direction: column; gap: 8px; }
  .pc-entry { display: flex; flex-direction: column; gap: 4px; }
  .pc-in { margin: 0; font-family: var(--font-mono); font-size: var(--fs-s); color: var(--text); white-space: pre-wrap; word-break: break-word; }
  .pc-count { color: var(--accent-text); }
  .pc-prompt { display: flex; align-items: flex-end; gap: 6px; padding: 6px 8px; border-block-start: 1px solid var(--border); background: var(--surface-2); }
  .pc-ps { font-family: var(--font-mono); font-size: var(--fs-s); color: var(--text-dim); padding-block-end: 6px; }
  .pc-input {
    flex: 1; min-inline-size: 0; resize: none; border: 1px solid var(--border); border-radius: var(--radius-s);
    padding: 4px 8px; background: var(--surface); color: var(--text); font-family: var(--font-mono); font-size: var(--fs-s); line-height: 1.5;
  }
  .pc-vars { padding: 8px; display: flex; flex-direction: column; gap: 6px; }
  .pc-var { padding: 6px 8px; border-radius: var(--radius-s); border: 1px solid var(--border); background: var(--surface); display: flex; flex-direction: column; gap: 4px; }
  .pc-var-top { display: flex; align-items: baseline; justify-content: space-between; gap: 6px; }
  .pc-var-name { font-family: var(--font-mono); font-size: var(--fs-xs); font-weight: 600; color: var(--accent-text); }
  .pc-var-type { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-dim); }
  .pc-var-prev { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text); word-break: break-all; }
  .is-on { background: var(--accent-soft); color: var(--accent-text); }
</style>
