// A story deleted in another window closes, unless something typed on its open
// tab would go with it. Real store, real ProductSync, real tab scripts.
import assert from 'node:assert/strict';
import test from 'node:test';
import { anything, flush, initComponent, loadRunes, settle } from './componentInit.ts';

const story = (id: string) => ({ id, title: id, workspace_id: 'ws', source_kind: 'jira', source_key: 'K-1', account_id: 'acc', tags: '' });
class ApiError extends Error { status = 404; }

async function page() {
  let deleted = false;
  const api = {
    get: async (url: string) => {
      if (url.endsWith('/product/stories')) return deleted ? [story('B')] : [story('A'), story('B')];
      if (url === '/product/stories/A' && deleted) throw new ApiError('gone');
      if (/^\/product\/stories\/[AB]$/.test(url)) return { story: story(url.slice(-1)), source: { body_md: 'Body' } };
      if (url.includes('/refinement')) return { thread: { model: null }, messages: [] };
      return [];
    },
  };
  const ws = { ws: { currentId: 'ws' } };
  const { product } = loadRunes('lib/stores/product.svelte', {
    imports: { 'lib/api/client': { api, ApiError }, 'lib/stores/workspace.svelte': ws },
    real: ['lib/stores/productHelpers', 'lib/heldRow', 'lib/quietRead'],
  });
  await product.loadStories();
  await product.select('A');
  const imports = {
    'lib/stores/product.svelte': { product },
    'lib/stores/workspace.svelte': ws,
    'modules/product/jiraIssue.svelte': { JiraIssue: class { full = null; editor = editor; } },
    'modules/product/jiraCommentDraft.svelte': { commentKey: () => '', JiraCommentDraft: { open: () => comment }, usePosting: () => ({ on: false }) },
    'lib/providers': { agentProviders: () => ['claude'], defaultAgentProvider: () => 'claude' },
    'lib/loadError': { loadErrorText: String },
  };
  const editor: { editingField: string | null } = { editingField: null };
  const comment = { text: '', sending: false };
  let refetch!: () => Promise<void>;
  const sync = initComponent('modules/product/ProductSync.svelte', {
    props: { order: () => product.stories, onopen: (s: { id: string }) => void product.select(s.id) },
    imports: { ...imports, 'lib/resourceSync.svelte': { useResourceSync: (o: { refetch: () => Promise<void> }) => { refetch = o.refetch; return anything(); } } },
    real: ['modules/product/storySelection'],
    expose: ['stillOpen', 'gone'],
  });
  return { product, sync, imports, editor, comment, goneElsewhere: async () => { deleted = true; await refetch(); await settle(); } };
}

type Page = Awaited<ReturnType<typeof page>>;
const OVERVIEW = { file: 'modules/product/OverviewTab.svelte', expose: ['beginEditTitle', 'cancelEditTitle', 'titleDraft', 'beginEditDesc', 'cancelEditDesc', 'descDraft', 'tagInput'] };
const TRANSCRIPTS = { file: 'modules/product/StoryTranscripts.svelte', expose: ['newTranscriptTitle', 'newTranscriptBody'] };
const CHAT = { file: 'modules/product/RefineChat.svelte', expose: ['inputText', 'loading'], props: { tid: 't1' } };
const ANALYSIS = { file: 'modules/product/AnalysisTab.svelte', expose: ['focusText'] };
const DESIGNS = { file: 'modules/product/StoryDesigns.svelte', expose: ['brief'], props: { story: story('A'), isEpic: false } };

async function run(tab: { file: string; expose: string[]; props?: Record<string, unknown> }, type?: (c: Record<string, any>, p: Page) => void) {
  const p = await page();
  const t = initComponent(tab.file, { imports: p.imports, expose: tab.expose, props: tab.props, globals: { document: { activeElement: null } }, real: ['lib/heldRow', 'lib/quietRead', 'modules/product/productPageHelpers', 'modules/product/analysisFindings', 'modules/product/analysisRuns'] });
  await settle();
  type?.(t.c, p);
  flush();
  await p.goneElsewhere();
  return { ...p, c: t.c, end: () => { t.destroy(); p.sync.destroy(); } };
}

const forms: [string, Parameters<typeof run>[0], (c: Record<string, any>, p: Page) => void][] = [
  ['the title editor', OVERVIEW, (c) => { c.beginEditTitle(); c.titleDraft = 'Mine'; }],
  ['the description editor', OVERVIEW, (c) => { c.beginEditDesc(); c.descDraft = 'Mine'; }],
  ['a Jira field editor', OVERVIEW, (_c, p) => { p.editor.editingField = 'labels'; }],
  ['a Jira comment', OVERVIEW, (_c, p) => { p.comment.text = 'Mine'; }],
  ['a new tag', OVERVIEW, (c) => { c.tagInput = 'mine'; }],
  ['a new transcript', TRANSCRIPTS, (c) => { c.newTranscriptBody = 'Mine'; }],
  ['a chat message', CHAT, (c) => { c.inputText = 'Mine'; }],
  ['the analysis focus', ANALYSIS, (c) => { c.focusText = 'Mine'; }],
  ['a design brief', DESIGNS, (c) => { c.brief = 'Mine'; }],
];
for (const [name, tab, type] of forms) {
  test(`a story deleted elsewhere stays open while ${name} holds typed text`, async () => {
    const r = await run(tab, type);
    assert.equal(r.product.selectedId, 'A');
    assert.equal(r.sync.c.stillOpen, true, 'the notice offers to close it');
    r.end();
  });
}

for (const tab of [OVERVIEW, TRANSCRIPTS, CHAT, ANALYSIS, DESIGNS]) {
  test(`with nothing typed in ${tab.file.split('/').pop()} it gives way to its neighbour`, async () => {
    const r = await run(tab);
    assert.equal(r.product.selectedId, 'B');
    assert.equal(r.sync.c.stillOpen, false);
    r.end();
  });
}

test('an editor opened but not changed holds nothing back', async () => {
  const r = await run(OVERVIEW, (c) => { c.beginEditTitle(); c.beginEditDesc(); });
  assert.equal(r.product.selectedId, 'B');
  r.end();
});

test('a closed tab no longer holds the story open', async () => {
  const p = await page();
  const t = initComponent(OVERVIEW.file, { imports: p.imports, expose: OVERVIEW.expose, real: ['modules/product/productPageHelpers'] });
  await settle();
  t.c.beginEditDesc();
  t.c.descDraft = 'Mine';
  assert.equal(p.product.hasUnsavedDraft(), true);
  t.destroy();
  assert.equal(p.product.hasUnsavedDraft(), false);
  p.sync.destroy();
});
