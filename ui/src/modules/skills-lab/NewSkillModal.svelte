<script lang="ts">
  import { onDestroy } from 'svelte';
  import { announce } from '../../lib/announce.svelte';
  import { loadErrorText } from '../../lib/loadError';
  // "New skill" sheet with a small template picker:
  //   • Blank           — a SKILL.md scaffold (frontmatter + When to use / Method)
  //   • From bundled    — start from a bundled skill's SKILL.md under a new name
  //   • Import a file   — a skill package .zip (the daemon unpacks it)
  // Importing from a URL isn't offered: the daemon has no fetch-a-package
  // endpoint, and fetching arbitrary URLs from the webview would bypass the
  // SSRF guard.
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { skillLabApi } from '../../lib/api/skillLab';
  import { noteKeptCopies } from './bundledActions';
  import type { BundledSkillView, LibrarySkill } from '../../lib/api/types';

  import SkillDraftActions from './SkillDraftActions.svelte';
  import type { SkillTabDraft } from './skillTabDrafts';

  type Template = 'blank' | 'bundled' | 'import';

  interface Props {
    bundled: BundledSkillView[];
    categories: string[];
    /** Existing names, to catch a clash before the daemon's 409. */
    taken: Set<string>;
    initial?: Template;
    onclose: () => void;
    oncreated: (s: LibrarySkill) => void;
  }
  let { bundled, categories, taken, initial = 'blank', onclose, oncreated }: Props = $props();

  // The sheet is re-created per open, so the initial template is read once.
  // svelte-ignore state_referenced_locally
  let template = $state<Template>(initial);
  let name = $state('');
  let category = $state('development');
  let description = $state('');
  let fromBundled = $state('');
  let file = $state<File | null>(null);
  let busy = $state(false);
  let disposed = false;
  onDestroy(() => { disposed = true; });
  let error = $state<string | null>(null);
  let touched = $state(false);

  const NAME_RE = /^[a-z0-9][a-z0-9-]{0,63}$/;
  const nameError = $derived.by(() => {
    if (template === 'import') return null;
    const n = name.trim();
    if (!n) return touched ? 'Give the skill a name.' : null;
    if (!NAME_RE.test(n)) return 'Use lowercase letters, digits and dashes (kebab-case), up to 64 characters.';
    if (taken.has(n)) return `A skill named “${n}” already exists in the library.`;
    return null;
  });
  // Tooltip for the disabled Create button (the inline name error only shows
  // after the field is touched).
  const blockReason = $derived(
    template === 'import'
      ? file
        ? ''
        : 'Choose a .zip skill package'
      : template === 'bundled' && !fromBundled
        ? 'Choose the bundled skill to start from'
        : !name.trim()
          ? 'Give the skill a name'
          : (nameError ?? ''),
  );
  const valid = $derived(
    template === 'import' ? !!file : !!name.trim() && !nameError && (template !== 'bundled' || !!fromBundled),
  );

  function pickBundled(n: string): void {
    const previous = bundled.find((x) => x.name === fromBundled);
    fromBundled = n;
    const b = bundled.find((x) => x.name === n);
    if (b) {
      if (!name.trim() || (previous && name === `${previous.name}-custom`)) name = `${b.name}-custom`;
      if (!category.trim() || category === (previous?.category || 'development')) category = b.category || category;
      if (!description.trim() || description === previous?.description) description = b.description;
    }
  }

  function captureDraft(): SkillTabDraft | null {
    return template === 'import' ? null : { kind: 'new', template, name, description, category, fromBundled };
  }
  function restoreDraft(draft: SkillTabDraft): void {
    if (draft.kind !== 'new') return;
    template = draft.template;
    name = draft.name;
    description = draft.description;
    category = draft.category;
    fromBundled = bundled.some(s => s.name === draft.fromBundled) ? draft.fromBundled : '';
    touched = false;
    error = null;
  }

  // The library reads one line per field. Keep prose in the method intact.
  function scalar(text: string): string {
    const line = text.trim().replace(/[\r\n]+/g, ' ');
    if (/^[a-zA-Z]/.test(line) && !/^(true|false|null|yes|no|on|off)$/i.test(line) && !/:(?:\s|$)|\s#/.test(line)) return line;
    return line.includes('"') && !line.includes("'") ? `'${line}'` : JSON.stringify(line);
  }

  function bundledBody(src: string): string {
    const header = /^---\r?\n([\s\S]*?)\r?\n---[ \t]*(?:\r?\n|$)/.exec(src);
    let fields = header?.[1] ?? '';
    const entries: readonly [string, string, RegExp][] = [
      ['name', name, /^name:.*(?:\r?\n[ \t]+.*)*/m],
      ['description', description, /^description:.*(?:\r?\n[ \t]+.*)*/m],
      ['category', category, /^category:.*(?:\r?\n[ \t]+.*)*/m],
    ];
    for (const [key, value, field] of entries) {
      if (!value.trim()) continue;
      const line = `${key}: ${scalar(value)}`;
      fields = field.test(fields) ? fields.replace(field, () => line) : `${line}\n${fields}`;
    }
    return `---\n${fields}\n---\n${src.slice(header?.[0].length ?? 0)}`;
  }

  function blankBody(): string {
    const n = name.trim();
    const d = description.trim() || 'What this skill does and when an agent should use it.';
    return `---\nname: ${scalar(n)}\ndescription: ${scalar(d)}\ncategory: ${scalar(category.trim() || 'development')}\nversion: 1\n---\n\n# ${n}\n\n## When to use\n\n${d}\n\n## Method\n\n1. \n2. \n3. \n\n## Output\n\nWhat the agent hands back, and in what shape.\n`;
  }

  async function create(): Promise<void> {
    touched = true;
    if (!valid || busy) return;
    busy = true;
    error = null;
    try {
      let s: LibrarySkill;
      if (template === 'import' && file) {
        const imported = await skillLabApi.importZip(file);
        noteKeptCopies(imported.kept_copies); // re-importing a skill Otto copied to a CLI
        s = imported;
      } else if (template === 'bundled') {
        const source = fromBundled;
        const src = await skillLabApi.getBundled(source);
        if (disposed || source !== fromBundled) return;
        s = await skillLabApi.create({ name: name.trim(), category: category.trim(), description: description.trim(), body: bundledBody(src.body) });
      } else {
        s = await skillLabApi.create({ name: name.trim(), category: category.trim(), description: description.trim(), body: blankBody() });
      }
      if (!disposed) oncreated(s);
    } catch (e) {
      const conflict = (e as { status?: unknown })?.status === 409 || /already exists/i.test(e instanceof Error ? e.message : '');
      error = conflict ? `A skill with that name already exists. Choose another name.` : loadErrorText(e);
    } finally {
      busy = false;
    }
  }

  const TEMPLATES: { id: Template; icon: 'file' | 'box' | 'download'; title: string; body: string }[] = [
    { id: 'blank', icon: 'file', title: 'Blank', body: 'A SKILL.md scaffold: frontmatter, when to use, method, output.' },
    { id: 'bundled', icon: 'box', title: 'From a bundled skill', body: 'Copy one of Otto’s skills under a new name and adapt it.' },
    { id: 'import', icon: 'download', title: 'Import a file', body: 'A skill package (.zip) with SKILL.md at its root.' },
  ];
  // Radiogroup keyboard: ←/→ (and ↑/↓) move the choice, as native radios do.
  let tplEl = $state<HTMLElement | null>(null);
  function onTplKey(e: KeyboardEvent): void {
    if (busy) return;
    const i = TEMPLATES.findIndex((t) => t.id === template);
    let n = -1;
    if (e.key === 'ArrowRight' || e.key === 'ArrowDown') n = (i + 1) % TEMPLATES.length;
    else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') n = (i - 1 + TEMPLATES.length) % TEMPLATES.length;
    if (n < 0) return;
    e.preventDefault();
    template = TEMPLATES[n].id;
    queueMicrotask(() => (tplEl?.querySelectorAll('[role="radio"]')[n] as HTMLElement | undefined)?.focus());
  }
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  $effect(() => { if (error) announce(`Couldn’t create the skill. ${error}`, { assertive: true }); });
</script>

<Modal title="New skill" width={560} {onclose}>
  <div class="templates" role="radiogroup" aria-label="Start from" tabindex="-1" bind:this={tplEl} onkeydown={onTplKey}>
    {#each TEMPLATES as t (t.id)}
      <button
        disabled={busy}
        class="tpl"
        class:active={template === t.id}
        role="radio"
        aria-checked={template === t.id}
        tabindex={template === t.id ? 0 : -1}
        onclick={() => (template = t.id)}
        data-testid="tpl-{t.id}"
      >
        <span class="tpl-icon"><Icon name={t.icon} size={16} /></span>
        <span class="tpl-title">{t.title}</span>
        <span class="tpl-body">{t.body}</span>
      </button>
    {/each}
  </div>

  {#if template === 'import'}
    <div class="field">
      <label for="ns-file">Skill package</label>
      <input id="ns-file" disabled={busy} class="input file" type="file" accept=".zip" onchange={(e) => (file = (e.currentTarget as HTMLInputElement).files?.[0] ?? null)} />
      <span class="hint">The skill’s name comes from the package. Existing skills are never overwritten.</span>
    </div>
  {:else}
    {#if template === 'bundled'}
      <div class="field">
        <label for="ns-src">Bundled skill</label>
        <select id="ns-src" disabled={busy} class="input" value={fromBundled} onchange={(e) => pickBundled((e.currentTarget as HTMLSelectElement).value)}>
          <option value="" disabled>Choose a skill…</option>
          {#each bundled as b (b.name)}<option value={b.name}>{b.name} · {b.category}</option>{/each}
        </select>
      </div>
    {/if}
    <div class="field">
      <label for="ns-name">Name</label>
      <input dir="ltr"
        id="ns-name" disabled={busy}
        class="input mono"
        bind:value={name}
        onblur={() => (touched = true)}
        placeholder="release-notes-writer"
        aria-invalid={!!nameError}
        aria-describedby="ns-name-hint"
        data-testid="new-skill-name"
      />
      {#if nameError}
        <span class="err" id="ns-name-hint">{nameError}</span>
      {:else}
        <span class="hint" id="ns-name-hint">Kebab-case. Agents load it by this name.</span>
      {/if}
    </div>
    <div class="row2">
      <div class="field">
        <label for="ns-cat">Category</label>
        <input dir="auto" id="ns-cat" disabled={busy} class="input" list="ns-cats" bind:value={category} placeholder="review" />
        <datalist id="ns-cats">{#each categories as c (c)}<option value={c}></option>{/each}</datalist>
      </div>
    </div>
    <div class="field">
      <label for="ns-desc">Description</label>
      <textarea dir="auto" id="ns-desc" disabled={busy} class="grow input" style:--min-rows={3} bind:value={description} placeholder="Draft release notes from the PRs merged since the last tag."></textarea>
      <span class="hint">Agents read this to decide when to use the skill — say what it does and when.</span>
    </div>
  {/if}
  {#if error}<p class="err">Couldn’t create the skill. {error}</p>{/if}

  {#snippet footer()}
    {#if template !== 'import'}
      <SkillDraftActions disabled={busy} dirty={!!(name || description || fromBundled || category !== 'development')} capture={captureDraft} restore={restoreDraft} />
    {/if}
    <button class="btn" onclick={onclose}>Cancel</button>
    <button class="btn primary" onclick={create} disabled={!valid || busy} title={!valid ? blockReason : undefined} data-testid="create-skill">
      {busy ? (template === 'import' ? 'Importing…' : 'Creating…') : template === 'import' ? 'Import skill' : 'Create skill'}
    </button>
  {/snippet}
</Modal>

<style>
  .templates {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 8px;
    margin-bottom: 16px;
  }
  .tpl {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 4px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text);
    text-align: start;
    cursor: pointer;
    font: inherit;
  }
  .tpl:hover {
    background: var(--hover);
  }
  .tpl.active {
    background: var(--accent-soft);
    border-color: var(--accent-line);
  }
  .tpl-icon {
    display: inline-flex;
    color: var(--text-dim);
  }
  .tpl.active .tpl-icon {
    color: var(--accent-text);
  }
  .tpl-title {
    font-weight: 600;
    font-size: var(--fs-m);
  }
  .tpl-body {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.4;
  }
  .field {
    margin-bottom: 12px;
  }
  .row2 {
    display: grid;
    grid-template-columns: 1fr;
  }
  textarea.input {
    height: auto;
    padding-block: 6px;
    resize: vertical;
    font: inherit;
  }
  .input.file {
    height: auto;
    padding-block: 4px;
  }
  .err {
    color: var(--danger);
    font-size: var(--fs-s);
    margin: 0;
  }
  @media (max-width: 640px) {
    .templates {
      grid-template-columns: 1fr;
    }
  }
</style>
