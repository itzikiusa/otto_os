<script lang="ts">
  // One script with its language: the picker, whether its program is ready, the
  // editor, and what went wrong in it. The tab of a request and the form of a
  // preset share it.
  import { untrack } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { langChosen, langEditor, langsByUse, recentLangs, scriptLang } from '../../../lib/api/scriptLangs';
  import type { ScriptLang, ScriptProgram } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyCodeEditor from '../../../lib/components/LazyCodeEditor.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { scriptRuns } from '../../../lib/stores/apiClient/scriptRuns.svelte';
  import { typedScripts } from '../../../lib/stores/apiClient/typedScripts';

  interface Props {
    /** Where this editor is: a person's own text is remembered by it. */
    place: string;
    /** The accessible name of the picker. */
    label: string;
    /** The file name without its ending. */
    file: string;
    code: string;
    lang: ScriptLang | undefined;
    root?: string;
    height?: number;
    onchange: (code: string) => void;
    onlang: (lang: ScriptLang | undefined) => void;
  }
  let { place, label, file, code, lang, root = '', height = 140, onchange, onlang }: Props = $props();

  // The last chosen first; the order stays while the picker is there.
  const langs = langsByUse(recentLangs());
  let lookError = $state('');
  let program = $state.raw<ScriptProgram | null>(null);
  let programOf = '';
  let editor = $state<ReturnType<typeof LazyCodeEditor>>();

  function look(): void {
    lookError = '';
    scriptRuns.look().catch((e: unknown) => { lookError = loadErrorText(e); });
  }
  $effect(() => untrack(look));

  // A program is asked about once the typing pauses, and again while it compiles.
  $effect(() => {
    const now = lang, text = code;
    void scriptRuns.changes;
    if (programOf !== `${now}:${text}`) { program = null; programOf = `${now}:${text}`; }
    if (!now || !text.trim()) return;
    const stop = new AbortController();
    const ask = async (): Promise<void> => {
      const got = await scriptRuns.program(now, text, untrack(() => place), stop.signal);
      if (stop.signal.aborted) return;
      program = got;
      if (got?.state === 'compiling') timer = setTimeout(ask, 1000);
    };
    let timer = setTimeout(ask, 600);
    return () => { clearTimeout(timer); stop.abort(); };
  });

  const known = $derived(new Map((scriptRuns.languages?.languages ?? []).map((l) => [l.lang, l])));
  // Without its tool the line below the picker says it all.
  const missing = $derived(!!lang && known.get(lang)?.available === false);
  const note = $derived.by(() => {
    if (!lang) return '';
    if (scriptRuns.languages && !scriptRuns.languages.allowed) return scriptRuns.languages.reason ?? 'You may not run programs in this workspace.';
    return known.get(lang)?.hint ?? '';
  });
  const problem = $derived.by(() => {
    if (missing) return null;
    if (program?.state === 'failed') return { message: program.error ?? 'It doesn’t compile.', line: program.error_line };
    const last = scriptRuns.problem;
    return last && last.lang === lang && last.code === code ? last : null;
  });
  const marks = $derived(problem?.line ? [{ line: problem.line, message: problem.message }] : []);

  // A long text is reported late: an undo counts until then.
  let restored = false;
  function edited(text: string): void {
    const back = restored;
    restored = false;
    if (text === code) return;
    typedScripts.edited(place, code, text, back);
    onchange(text);
  }
  function choose(raw: string): void {
    langChosen(raw as ScriptLang);
    onlang(scriptLang(raw));
  }
</script>

<div class="bar">
  <select class="input" aria-label={label} value={lang ?? 'js'} onchange={(e) => choose(e.currentTarget.value)}>
    {#each langs as l (l.id)}<option value={l.id}>{l.label}{known.get(l.id)?.available === false ? ' (not installed)' : ''}</option>{/each}
    {#if lang && !langs.some((l) => l.id === lang)}<option value={lang}>{lang}</option>{/if}
  </select>
  {#if missing}<!-- said below -->
  {:else if program?.state === 'compiling'}<span class="state" use:announceShown={{ text: 'Compiling' }}><Icon name="refresh" size={12} />Compiling…</span>
  {:else if program?.state === 'ready'}<span class="state ok" use:announceShown={{ text: 'Ready' }}><Icon name="check" size={12} />Ready</span>
  {:else if program?.state === 'failed'}<span class="state bad"><Icon name="warning" size={12} />Doesn’t compile</span>{/if}
</div>
{#if note}<p class="note"><bdi>{note}</bdi></p>{/if}
{#if lang && lookError}<LoadState what="the languages of this computer" variant="compact" rows={1} loading={false} error={lookError} onretry={look} />{/if}
<div class="editor" style:block-size="{height}px">
  <LazyCodeEditor bind:this={editor} tokens lsp={false} path="{file}.{langEditor(lang) || 'txt'}" content={code} {root} language={langEditor(lang)} readOnly={false} securityFindings={marks} onrestore={() => { restored = true; }} onchange={edited} />
</div>
{#if problem}
  <div class="problem" use:announceShown={{ text: problem.message, assertive: true }}>
    {#if problem.line}{@const line = problem.line}<button type="button" class="btn small" onclick={() => editor?.goToLine(line)}>Line {line}</button>{/if}
    <pre class="mono" dir="ltr">{problem.message}</pre>
  </div>
{/if}

<style>
  .bar { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 10px; margin-block-end: 4px; }
  .bar select { inline-size: auto; min-inline-size: 130px; }
  .state { display: inline-flex; align-items: center; gap: 4px; font-size: var(--fs-s); color: var(--text-dim); }
  .state.ok { color: var(--success); }
  .state.bad { color: var(--danger); }
  .note { margin: 0 0 6px; font-size: var(--fs-s); line-height: 1.45; color: var(--warning); overflow-wrap: anywhere; }
  .editor { border: 1px solid var(--border); border-radius: var(--radius-s); overflow: hidden; }
  .problem { display: flex; align-items: baseline; gap: 8px; margin-block-start: 6px; color: var(--danger); }
  .problem button { flex: none; }
  pre { flex: 0 1 auto; min-inline-size: 0; max-block-size: 120px; overflow: auto; margin: 0; font-size: var(--fs-s); line-height: 1.5; white-space: pre-wrap; overflow-wrap: anywhere; user-select: text; }
  @media (max-width: 640px), (pointer: coarse) { select, button { min-block-size: 44px; } }
</style>
