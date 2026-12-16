import { test } from 'node:test';
import assert from 'node:assert/strict';
import { DraftPersistence, emptyDraft, acknowledgeDraft, snapshotDraft } from '../src/lib/stores/runtimeDraftPersistence.ts';
import {
  clampComposerCursor,
  clearComposerCursorStates,
  getComposerCursorState,
  restoreComposerCursorOnElement,
  saveComposerCursorState,
} from '../src/lib/stores/runtimeDraftCursor.ts';

const deferred = <T>() => { let resolve!: (value:T)=>void; const promise = new Promise<T>(r=>resolve=r); return {promise,resolve}; };
test('late recovery keeps typing and restores untouched attachment fields', async () => {
  const pending = deferred<any>(); const draft = emptyDraft();
  const saved = {...emptyDraft(), text:'older', images:[{name:'a.png',mime:'image/png',data_base64:'AA=='}]};
  const p = new DraftPersistence(draft, {load:()=>pending.promise, save:async d=>({revision:2,draft:d})}, ()=>true);
  const loading = p.load(); draft.text='new typing';
  pending.resolve({revision:1,draft:saved}); await loading;
  assert.equal(draft.text,'new typing'); assert.equal(draft.images[0]?.name,'a.png');
});
test('edits made before initial recovery are saved before another device can refresh them away', async () => {
  for (const initial of [null, { ...emptyDraft(), text: 'old', images: [{ name: 'old.png', mime: 'image/png', data_base64: 'AQ==' }] }]) {
    const draft = emptyDraft();
    const pending = deferred<any>();
    const writes: number[] = [];
    let stored = initial;
    let first = true;
    const p = new DraftPersistence(draft, {
      load: async () => {
        if (first) { first = false; return pending.promise; }
        return { revision: 8, draft: stored };
      },
      save: async (value, revision) => {
        writes.push(revision);
        stored = value;
        return { revision: 8, draft: value };
      },
    }, () => true);
    const loading = p.load();
    const message = 'בדיקה 👩🏽‍💻 مرحبا 🇦🇪 ☀️ 👨‍👩‍👧‍👦';
    draft.text = message;
    draft.effort = '';
    draft.images.push({ name: 'new.png', mime: 'image/png', data_base64: 'Ag==' });
    const saving = p.save();
    pending.resolve({ revision: 7, draft: initial });
    await Promise.all([loading, saving]);
    await p.syncIfClean();
    assert.deepEqual(writes, [7]);
    assert.equal(draft.text, message);
    assert.equal(draft.effort, '');
    assert.deepEqual(draft.images.map(i => i.name), initial ? ['old.png', 'new.png'] : ['new.png']);
  }
});
test('the send snapshot is independent of mutable attachment and context metadata', () => {
  const draft = emptyDraft();
  draft.images = [{ name: 'before', mime: 'image/png', data_base64: 'AQ==' }];
  draft.context = [{ id: 'a', kind: 'diff', text: 'before', label: 'Change' }];
  const sent = snapshotDraft({ ...draft, pickedMode: null, freshContext: false });
  draft.images[0].name = 'after';
  draft.context[0].text = 'after';
  assert.equal(sent.images[0].name, 'before');
  assert.equal(sent.context[0].text, 'before');
});
test('saves serialize and drain the newest edit after an in-flight save', async () => {
  const pending = deferred<any>(); const draft = emptyDraft(); const calls:any[]=[];
  const p = new DraftPersistence(draft, {load:async()=>({revision:0,draft:null}), save:async(d,r)=>{calls.push([d,r]);return calls.length===1?pending.promise:{revision:2,draft:d};}}, ()=>true);
  await p.load(); draft.text='one'; const saving=p.save(); draft.text='two'; void p.save();
  pending.resolve({revision:1,draft:calls[0][0]}); await saving;
  assert.equal(calls.length,2); assert.equal(calls[1][0].text,'two'); assert.equal(calls[1][1],1);
});
test('identity change discards late recovery and acknowledgement preserves newer content', async () => {
  const pending=deferred<any>(); const draft=emptyDraft(); let owns=true;
  const p=new DraftPersistence(draft,{load:()=>pending.promise,save:async d=>({revision:1,draft:d})},()=>owns);
  const loading=p.load(); owns=false; pending.resolve({revision:1,draft:{...emptyDraft(),text:'private'}}); await loading;
  assert.equal(draft.text,'');
  draft.text='sent'; draft.context=[{id:'1',kind:'diff',label:'diff',text:'first'}];
  const snapshot=structuredClone(draft); draft.text='next'; draft.context.push({id:'2',kind:'diff',label:'diff2',text:'second'});
  acknowledgeDraft(draft,snapshot); assert.equal(draft.text,'next'); assert.deepEqual(draft.context.map(x=>x.id),['2']);
});

test('failed initial load retry cannot overwrite typing and merges newly added context', async () => {
  const draft=emptyDraft(); let attempt=0;
  const p=new DraftPersistence(draft,{load:async()=>{if (++attempt===1) throw Error('offline'); return {revision:3,draft:{...emptyDraft(),text:'saved',context:[{id:'old',kind:'diff',label:'old',text:'old'}]}};},save:async d=>({revision:4,draft:d})},()=>true);
  await p.load(); draft.text='typed while offline'; draft.context=[{id:'new',kind:'diff',label:'new',text:'new'}]; await p.retry();
  assert.equal(draft.text,'typed while offline'); assert.deepEqual(draft.context.map(c=>c.id),['old','new']);
});
test('offline draft errors give the next step without repeating the save failure heading', async () => {
  const draft = emptyDraft();
  const statuses: [string, string | undefined][] = [];
  const revisions: number[] = [];
  let reads = 0;
  const p = new DraftPersistence(draft, {
    load: async () => {
      if (++reads === 2) throw { status: 503 };
      return { revision: reads === 1 ? 0 : 5, draft: null };
    },
    save: async (value, revision) => {
      revisions.push(revision);
      if (revisions.length === 1) throw { status: 503 };
      if (revision === 0) throw { status: 409 };
      return { revision: revision + 1, draft: value };
    },
  }, () => true, (status, detail) => statuses.push([status, detail]));
  await p.load();
  draft.text = 'Keep this draft.  \n';
  await p.save();
  assert.deepEqual(statuses.at(-1), ['error', 'Retry when connected.']);
  await p.retry();
  assert.deepEqual(statuses.at(-1), ['error', 'This draft changed in another window. Retry to save this version.']);
  await p.retry();
  assert.deepEqual(statuses.at(-1), ['error', 'Retry when connected.']);
  assert.deepEqual(revisions, [0, 0]);
  await p.retry();
  assert.deepEqual(revisions, [0, 0, 5]);
  assert.equal(statuses.at(-1)?.[0], 'saved');
  assert.equal(draft.text, 'Keep this draft.  \n');
});
test('conflicting window is never overwritten automatically; explicit Retry updates its revision', async () => {
  const draft=emptyDraft(); const calls:number[]=[]; let loadCount=0;
  const p=new DraftPersistence(draft,{load:async()=>({revision:loadCount++?5:0,draft:null}),save:async(d,r)=>{calls.push(r); if(r===0) throw {status:409}; return {revision:r+1,draft:d};}},()=>true);
  await p.load(); draft.text='local'; await p.save(); draft.text='local edited'; await p.save(); assert.deepEqual(calls,[0]);
  await p.retry(); assert.deepEqual(calls,[0,5]); assert.equal(draft.text,'local edited');
});
test('send acknowledgement persists empty content behind an older in-flight save', async () => {
  const draft=emptyDraft(); const pending=deferred<any>(); const calls:any[]=[];
  const p=new DraftPersistence(draft,{load:async()=>({revision:0,draft:null}),save:async(d,r)=>{calls.push(d);return calls.length===1?pending.promise:{revision:r+1,draft:d};}},()=>true);
  await p.load(); draft.text='sent'; const writing=p.save(); const submitted=structuredClone(draft); acknowledgeDraft(draft,submitted); void p.save();
  pending.resolve({revision:1,draft:calls[0]}); await writing;
  assert.deepEqual(calls.map(c=>c.text),['sent','']);
});

test('conflict retry compares local content against the refreshed remote draft', async () => {
  const draft=emptyDraft(); let reads=0; let remote={...emptyDraft(),text:'original'}; let attempts=0;
  const p=new DraftPersistence(draft,{load:async()=>({revision:++reads,draft:structuredClone(remote)}),save:async(d,r)=>{attempts++; if(attempts===1) throw {status:409};remote=structuredClone(d);return {revision:r+1,draft:d};}},()=>true);
  await p.load(); remote.text='other window'; draft.text='edited'; await p.save(); draft.text='original'; await p.retry();
  assert.equal(remote.text,'original'); assert.equal(attempts,2);
});

test('recovery of an unchanged composer does not write a new revision', async () => {
  const { composerContent } = await import('../src/lib/stores/runtimeDraftPersistence.ts');
  const composer={text:'',images:[],context:[],model:null,effort:null,pickedMode:null,freshContext:false};
  let writes=0;
  const p=new DraftPersistence(composerContent(composer),{load:async()=>({revision:4,draft:emptyDraft()}),save:async d=>{writes++;return {revision:5,draft:d};}},()=>true);
  await p.save(); assert.equal(writes,0);
});

test('acknowledgement consumes only the submitted count of identical attachments', () => {
  const draft=emptyDraft();
  const image={name:'same.png',mime:'image/png',data_base64:'AA=='};
  draft.images=[{...image}];
  const submitted=structuredClone(draft);
  draft.images.push({...image});
  acknowledgeDraft(draft,submitted);
  assert.deepEqual(draft.images,[image]);
});

test('syncIfClean updates revision after another surface sends/clears the draft so subsequent edits never 409', async () => {
  const draft = emptyDraft();
  let serverRevision = 1;
  let serverDraft: ReturnType<typeof emptyDraft> | null = {
    ...emptyDraft(),
    text: 'draft before mobile send',
  };
  const savedRevisions: number[] = [];
  const p = new DraftPersistence(
    draft,
    {
      load: async () => ({
        revision: serverRevision,
        draft: serverDraft ? structuredClone(serverDraft) : null,
      }),
      save: async (d, r) => {
        savedRevisions.push(r);
        if (r !== serverRevision) throw { status: 409 };
        serverRevision = r + 1;
        serverDraft = structuredClone(d);
        return { revision: serverRevision, draft: structuredClone(d) };
      },
    },
    () => true,
  );

  await p.load();
  assert.equal(draft.text, 'draft before mobile send');

  // Another window/mobile sends the prompt: clears server draft and bumps revision 1 -> 4.
  serverRevision = 4;
  serverDraft = { ...emptyDraft(), model: 'claude-sonnet-4-6' };

  await p.syncIfClean();
  assert.equal(draft.text, '');
  assert.equal(draft.model, 'claude-sonnet-4-6');

  // User returns to this window, pastes an image + types, and saves cleanly at revision 4 with zero 409.
  draft.text = 'follow-up after mobile turn';
  draft.images = [{ name: 'clip.png', mime: 'image/png', data_base64: 'AA==' }];
  await p.save();
  assert.deepEqual(savedRevisions, [4]);
  assert.equal(serverRevision, 5);
});

test('syncIfClean never overwrites typing or image paste started while GET is in flight', async () => {
  const inflightSync = deferred<any>();
  const draft = emptyDraft();
  let loadCalls = 0;
  const savedCalls: Array<{ text: string; imageCount: number; rev: number }> = [];

  const p = new DraftPersistence(
    draft,
    {
      load: () => {
        loadCalls++;
        if (loadCalls === 1) return Promise.resolve({ revision: 2, draft: null });
        return inflightSync.promise;
      },
      save: async (d, r) => {
        savedCalls.push({ text: d.text, imageCount: d.images.length, rev: r });
        if (r !== 7) throw { status: 409 };
        return { revision: 8, draft: structuredClone(d) };
      },
    },
    () => true,
  );

  await p.load();

  // Window regains focus -> syncIfClean() starts GET; user immediately pastes & types before GET finishes!
  const syncing = p.syncIfClean();
  draft.text = 'typed during focus sync';
  draft.images = [{ name: 'paste.png', mime: 'image/png', data_base64: 'BB==' }];
  const saving = p.save();

  // Server had cleared the draft at revision 7 after another surface sent a turn.
  inflightSync.resolve({ revision: 7, draft: null });
  await Promise.all([syncing, saving]);

  assert.equal(draft.text, 'typed during focus sync');
  assert.equal(draft.images.length, 1);
  assert.deepEqual(savedCalls, [{ text: 'typed during focus sync', imageCount: 1, rev: 7 }]);

  // And when local composer already has unsaved edits, syncIfClean() is a complete no-op.
  draft.text = 'dirty local edit';
  const loadsBefore = loadCalls;
  await p.syncIfClean();
  assert.equal(loadCalls, loadsBefore);
  assert.equal(draft.text, 'dirty local edit');
});

test('composer cursor and scrollTop state persists across thread switches and clamps safely to draft length', () => {
  clearComposerCursorStates();
  saveComposerCursorState('rt:ses_alpha', {
    selectionStart: 12,
    selectionEnd: 18,
    scrollTop: 94,
    direction: 'forward',
  });
  saveComposerCursorState('rt:ses_beta', {
    selectionStart: 3,
    selectionEnd: 3,
    scrollTop: 0,
  });

  const alpha = getComposerCursorState('rt:ses_alpha');
  assert.deepEqual(alpha, {
    selectionStart: 12,
    selectionEnd: 18,
    scrollTop: 94,
    direction: 'forward',
  });

  const clamped = clampComposerCursor(alpha!, 15);
  assert.deepEqual(clamped, {
    selectionStart: 12,
    selectionEnd: 15,
    scrollTop: 94,
    direction: 'forward',
  });

  let appliedRange: [number, number, string | undefined] | null = null;
  const fakeTextarea = {
    value: '0123456789abcdef',
    scrollTop: 0,
    setSelectionRange(s: number, e: number, d?: string) {
      appliedRange = [s, e, d];
    },
  };
  assert.equal(restoreComposerCursorOnElement(fakeTextarea, 'rt:ses_alpha'), true);
  assert.deepEqual(appliedRange, [12, 16, 'forward']);
  assert.equal(fakeTextarea.scrollTop, 94);

  clearComposerCursorStates();
  assert.equal(getComposerCursorState('rt:ses_alpha'), null);
});

test('explicit "Default model" choice (model: null) persists as model_default: true and recovers without spurious saves', async () => {
  const { composerContent } = await import('../src/lib/stores/runtimeDraftPersistence.ts');
  const composer = {
    text: '',
    images: [],
    context: [],
    model: undefined as string | null | undefined,
    effort: null,
    pickedMode: null,
    freshContext: false,
  };
  let serverDraft: ReturnType<typeof emptyDraft> | null = null;
  let serverRev = 0;
  let writeCount = 0;

  const p1 = new DraftPersistence(
    composerContent(composer),
    {
      load: async () => ({ revision: serverRev, draft: serverDraft ? structuredClone(serverDraft) : null }),
      save: async (d, r) => {
        writeCount++;
        serverRev = r + 1;
        serverDraft = structuredClone(d);
        return { revision: serverRev, draft: structuredClone(d) };
      },
    },
    () => true,
  );

  await p1.load();
  assert.equal(composer.model, undefined, 'unchosen model stays undefined so session.model is inherited');

  // User explicitly chooses "Default model" (`model = null`) on a session with a pinned model.
  composer.model = null;
  await p1.save();
  assert.equal(writeCount, 1);
  assert.equal((serverDraft as ReturnType<typeof emptyDraft> | null)?.model_default, true);

  // Fresh window recovers the draft: `composer.model` comes back `null` (not `undefined`), with zero extra writes.
  const composer2 = {
    text: '',
    images: [],
    context: [],
    model: undefined as string | null | undefined,
    effort: null,
    pickedMode: null,
    freshContext: false,
  };
  const p2 = new DraftPersistence(
    composerContent(composer2),
    {
      load: async () => ({ revision: serverRev, draft: serverDraft ? structuredClone(serverDraft) : null }),
      save: async (d, r) => {
        writeCount++;
        return { revision: r + 1, draft: structuredClone(d) };
      },
    },
    () => true,
  );
  await p2.load();
  assert.equal(composer2.model, null, 'explicit Default model survives round-trip as null');
  await p2.save();
  assert.equal(writeCount, 1, 'recovering unchanged model_default draft must not write a new revision');
});

test('an old draft acknowledgement or read never replaces newer local text', async () => {
  const current = emptyDraft();
  const states: string[] = [];
  let revision = 2;
  const p = new DraftPersistence(current, {
    load: async () => ({ revision: 2, draft: null }),
    save: async (draft) => ({ revision, draft }),
  }, () => true, state => states.push(state));
  await p.load();
  current.text = 'Read the report';
  await p.save();
  assert.equal(states.at(-1), 'error');
  await p.syncIfClean();
  assert.equal(current.text, 'Read the report');
  revision = 3;
  await p.retry();
  assert.equal(states.at(-1), 'saved');
  await p.syncIfClean();
  assert.equal(current.text, 'Read the report');
});

test('a double Retry after a conflict cannot rewind an acknowledged draft revision', async () => {
  const draft = emptyDraft();
  const delayed = deferred<{revision: number; draft: null}>();
  const writes: number[] = [];
  let reads = 0;
  let revision = 5;
  const writer = new DraftPersistence(draft, {
    load: async () => {
      reads++;
      if (reads === 1) return {revision: 0, draft: null};
      return reads === 2 ? {revision, draft: null} : delayed.promise;
    },
    save: async (value, rev) => {
      writes.push(rev);
      if (rev !== revision) throw {status: 409};
      return {revision: ++revision, draft: value};
    },
  }, () => true);
  await writer.load();
  draft.text = 'first';
  await writer.save();
  const first = writer.retry();
  const second = writer.retry();
  await first;
  delayed.resolve({revision: 5, draft: null});
  await second;
  draft.text = 'second';
  await writer.save();
  assert.deepEqual(writes, [0, 5, 6]);
  assert.equal(writer.canEvict(), true);
});
