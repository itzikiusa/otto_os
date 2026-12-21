import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readFileSync } from 'node:fs';
import { applyChoice, newPractice, sampleTree, sampleDiff } from '../src/lib/firstRun/rehearsal.ts';
import { describeStatus, duplicateRepo, goals, readDraft, readCounts, recordExit, stageStarter, hasStarter, takeStarter, type StarterDraft } from '../src/lib/firstRun/starter.ts';
import { instructionsFor, changedControls, relevantGuide, versionNotice, transcript } from '../src/modules/help/context.ts';
import { parseFilmManifest, parseSection, searchSections } from '../src/modules/help/guide.ts';

function section(id: string) {
  const filename = id + '.md';
  return parseSection(filename, readFileSync(new URL('../src/modules/help/sections/' + filename, import.meta.url), 'utf8'))!;
}

test('new and returning profiles keep the selected goal and request, ignoring hostile goal keys', () => {
  assert.equal(readDraft(null, 'repeat').request, goals.repeat.example);
  assert.equal(readDraft(null, '__proto__').goal, 'question');
  assert.deepEqual(readDraft('{"goal":"workflow","request":"my check"}', 'change'), {goal:'workflow', request:'my check'});
  assert.equal(readDraft('malformed', null).goal, 'question');
});

test('draft moves only once into the chosen destination, person and workspace', () => {
  const draft: StarterDraft = { target: 'scheduled-tasks', user: 'one', workspace: 'repo', prompt: goals.question.example, cwd: '/repo', account: '', provider: 'codex' };
  stageStarter(draft);
  assert.ok(hasStarter('scheduled-tasks'));
  assert.equal(hasStarter('threads'), false);
  assert.equal(takeStarter('threads','one','repo'), undefined);
  assert.equal(takeStarter('scheduled-tasks','one','repo')?.prompt, goals.question.example);
  assert.equal(takeStarter('scheduled-tasks','one','repo'), undefined);
  assert.equal(hasStarter('scheduled-tasks'), false);
  for (const [user, workspace] of [['other','repo'], ['one','other']]) {
    stageStarter(draft);
    assert.equal(takeStarter('scheduled-tasks',user,workspace), undefined);
    assert.equal(takeStarter('scheduled-tasks','one','repo'), undefined);
  }
});

test('sample actions require approval, stop beats timer, review and undo restore the tree', () => {
  const ready = newPractice();
  const running = applyChoice(ready,'run');
  const partial = applyChoice(running,'stop');
  assert.equal(applyChoice(partial,'complete'), partial);
  assert.match(partial.history[0],/package.json/);
  assert.equal(sampleDiff(partial), '');
  const edit = applyChoice(applyChoice(partial,'run'), 'complete');
  assert.equal(sampleDiff(applyChoice(edit, 'deny')), '');
  const edited = applyChoice(edit,'allow');
  assert.equal(applyChoice(edited,'allow'), edited);
  const reviewed = applyChoice(edited,'deny');
  assert.equal(sampleDiff(reviewed), '-Start with npm strt.\n+Start with npm start.');
  assert.deepEqual(applyChoice(reviewed,'undo').tree, sampleTree);
  assert.equal(sampleDiff(ready), '');
  assert.equal(edited.head.files['README.md'],ready.tree['README.md']);
  assert.notEqual(edited.tree['README.md'],edited.head.files['README.md']);
  assert.equal(sampleDiff(newPractice()),'');
});

test('canonical checkout is reused, branch upstream and mixed index status match local observations', () => {
  const repo = { id:'r', path:'/src/project', name:'project', workspace_id:'w', workspace_name:'W', remote_url:null, provider:null, current:true };
  assert.equal(duplicateRepo('/src/project/', [repo]), repo);
  assert.equal(duplicateRepo('/src/project-old', [repo]), undefined);
  const s = {branch:'main',upstream:null,ahead:0,behind:0,changes:[]};
  assert.match(describeStatus(s),/No upstream.*\nWorking tree clean/);
  assert.match(describeStatus({...s, upstream:'origin/main', ahead:2, changes:[{path:'a',kind:'modified',orig_path:null,staged:true,unstaged:true}]}), /Tracking origin\/main · 2 ahead, 0 behind\n1 changed file · 1 staged/);
});

test('local setup exit counts need explicit opt-in and reject extra data', () => {
  assert.equal(recordExit(null,1), null);
  assert.equal(recordExit('0,0,0,0,0',2),'0,0,1,0,0');
  assert.equal(recordExit('0,0,0,0,0',5),null);
  assert.equal(readCounts('0,1,0,0,0,extra'), null);
});

test('actual CLI errors and aliases reach guides without a full-text match', () => {
  const guides = ['agents','command-bar','git','settings','scheduled-tasks','connections'].map(section);
  for (const [query,id] of [['fatal: The current branch demo has no upstream branch.', 'git'], ['git st','git'], ['zsh: command not found: claude','agents'],['crontab','scheduled-tasks'], ['command palette','command-bar'], ['TypeError: Failed to fetch','settings'], ['host key verification failed.','connections']]) {
    assert.equal(searchSections(guides,query)[0].section.id, id, query);
  }
});

test('role and platform control the searchable text, leaving the full guide intact', () => {
  const viewer = {desktop:false,phone:true,root:false,settings:false,users:false,editor:false};
  const admin = {desktop:true,phone:false,root:true,settings:true,users:true,editor:true};
  for (const [id, phrase] of [['keyboard-shortcuts','Desktop app menus'],['settings','Groups & access'],['usage','Set budgets and storage'],['getting-started','Try an agent']]) {
    const guide = section(id);
    assert.ok(!relevantGuide(guide, viewer).body.includes(phrase),id);
    assert.ok(relevantGuide(guide, admin).body.includes(phrase),id);
    assert.ok(!relevantGuide(guide, admin).body.includes('<!-- audience:'), id);
  }
});

test('release-specific notice and returning tour only include changed controls', () => {
  assert.equal(versionNotice('v0.8.6-rc.4'), '');
  assert.match(versionNotice('0.8.5'), /0\.8\.5/);
  assert.deepEqual(changedControls('0.8.6-rc.4','0.8.6-rc.2',false).map(c=>c.route),['mcp']);
  assert.deepEqual(changedControls('0.8.6-rc.4','0.8.6-rc.3',true).map(c=>c.route),['settings/remote-computers']);
  assert.equal(changedControls('0.8.6','0.8.6',true).length,0);
});

test('each shipping tour chapter has offline text', () => {
  const read = (name: string) => readFileSync(new URL('../src/lib/walkthroughs/'+name,import.meta.url), 'utf8');
  const film = parseFilmManifest(JSON.parse(read('film.json')))!;
  const cues = transcript(read(film.captions!));
  for (const chapter of film.chapters)
    assert.ok(cues.some(c => c.text && c.start >= chapter.start && c.start < chapter.start + chapter.duration),chapter.id);
});

test('direct links and search share read-only instructions for each starter destination', () => {
  const viewer = {desktop:false,phone:true,root:false,settings:false,users:false,editor:false};
  for (const id of ['agents','threads','git','api','scheduled-tasks','workflows','ide','aws','ci','mcp','database','brokers','browser','channels','connections','containers','design','insights','kubernetes','loops','personal-agents','plugins','product','rooms','skills-eval','vault']) {
    const original = section(id);
    const internal = instructionsFor(original,viewer,true,false);
    assert.match(internal.body,/## With view access/);
    assert.doesNotMatch(internal.body,/## Everything it can do/);
    assert.deepEqual(instructionsFor(original,viewer,false,false).shortcuts,[]);
    assert.match(instructionsFor(original,viewer,true,true).body,/## (Getting started|Start a room)/);
    assert.deepEqual(searchSections([internal], '## Getting started'), []);
  }
  const phone = instructionsFor(section('phone-and-remote'),viewer,true,false);
  assert.match(phone.body,/Menu → Commands/);
  assert.doesNotMatch(phone.body,/tap the terminal to type/);
  assert.doesNotMatch(instructionsFor(section('snip'),viewer,true,false).body,/⌘⌃⇧2/);
  assert.match(instructionsFor(section('desktop-app'),viewer,true,true).body,/Show other platforms and roles/);
});
