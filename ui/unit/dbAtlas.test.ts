import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { navTarget } from '../src/modules/database/grid-range.ts';
import { comparePlans } from '../src/modules/database/pg-plans.ts';
import { fieldTypes, redisCoverage, precisionRisk, orderRisk } from '../src/modules/database/grid-inspection.ts';
import { estimateResultBytes, ResultBudget } from '../src/lib/stores/db-result-budget.ts';

const gridPath = new URL('../src/modules/database/GridView.svelte', import.meta.url);

test('JSON click and range are inert, Enter and expand restore the roving grid owner', () => {
  const data = { nested: [null, ''] };
  const opened: unknown[] = [];
  let copied = '';
  let focused = 0;
  const g = componentFunctions(gridPath, ['onBodyClick','onGridKeydown'], {
    mini: false, flow: {isEditableCell: () => false, openCell: (v: unknown) => opened.push(v)}, cellHit: (e: unknown) => e,
    cellValue: () => data, scrollEl: { focus() { focused++; } }, anchor: null, focusCell: null,
    cols:[0,1], viewRows:[{row:[data, null],idx:0}], result:{columns:[]}, viewportH:500,HEAD_H:40,ROW_H:26,
    navTarget, range:null, cellStr: JSON.stringify, window:{ getSelection: () => null }, gridValue: () => data,
    rememberCopy() {}, copyWithToast: (s:string) => {copied=s;}, precisionRisk,
  });
  const hit = {kind:'j', vpos:0,pos:0,idx:0,ci:0};
  g.onBodyClick(hit);
  g.onGridKeydown({key:'c',ctrlKey:true,preventDefault(){}});
  assert.equal(copied,JSON.stringify(data));
  g.onBodyClick({...hit,pos:1,shiftKey:true});
  assert.equal(g.anchor.c,0);
  assert.equal(g.focusCell.c,1);
  assert.equal(opened.length,0);
  g.onBodyClick(hit);
  g.onGridKeydown({key:'Enter',preventDefault(){}});
  g.onBodyClick({...hit,expand:true});
  assert.equal(focused,4);
  assert.deepEqual(opened,[data,data]);
});

test('1280 by 800 short query returns a full grid row without resizing a long query', () => {
  const q = componentFunctions(new URL('../src/modules/database/QueryEditor.svelte', import.meta.url), ['defaultEditorH'], {
    window:{innerHeight:800,innerWidth:1280}, tab:{statement:'select * from shop.orders order by id'}, maxEditorH:()=>540,
  });
  assert.ok(132 - q.defaultEditorH(true) >= 26);
  assert.equal(q.defaultEditorH(false),540);
  q.tab.statement = 'line\n'.repeat(30);
  assert.equal(q.defaultEditorH(true),336);
});

test('stale estimate, changed operator, unexecuted node and join fanout', () => {
  const root = {'Node Type':'Hash Join','Plan Rows':4};
  const estimated = [{Plan:{...root,Plans:[{'Node Type':'Seq Scan','Plan Rows':7}]}}];
  const actual = [{Plan:{...root,'Actual Rows':400,Plans:[{'Node Type':'Index Scan','Actual Rows':10},{'Node Type':'Seq Scan','Actual Loops':0,'Actual Rows':0}]}}];
  const rows=comparePlans(estimated,actual);
  assert.equal(rows[0].error,396);
  assert.equal(rows[0].fanout,40);
  assert.equal(rows[1].changed,true);
  assert.equal(rows[1].error,undefined);
  assert.equal(rows[2].actual,undefined);
});

test('ordering ignores literals and nested ORDER BY, warns on partial composite keys', () => {
  const key = ['tenant','id'];
  assert.equal(orderRisk("SELECT 'ORDER BY id' FROM (SELECT * FROM x ORDER BY id) t",key)?.label,'unordered');
  assert.equal(orderRisk('SELECT * FROM x ORDER BY tenant DESC',key)?.label,'ties possible');
  assert.equal(orderRisk('SELECT * FROM x ORDER BY "tenant" DESC, "id" NULLS LAST',key),null);
  assert.equal(orderRisk('SELECT * FROM x ORDER BY id',[])?.label,'check ties');
});

test('live sample reports limited coverage and mixed field types', () => {
  const nodes = [{kind:'key_namespace' as const,id:'a',has_children:true,label:'a',detail:'50+'}];
  assert.match(redisCoverage('100 keys',nodes,false),/50%/);
  assert.match(redisCoverage('40 keys',nodes,false),/changed/);
  assert.doesNotMatch(redisCoverage('100 keys',nodes,true),/%/);
  const fields = fieldTypes({columns:[{name:'v'}],rows:[[null],[''],[{}],[[1]]],truncated:true,stats:{duration_ms:1,row_count:4}});
  assert.match(fields[0].summary,/null or absent 1.*string 1.*object 1.*array 1/);
});

test('spreadsheet precision guard counts significant digits', () => {
  for (const value of ['.1234567890123456', '-.1234567890123456E-4', '0.1234567890123456','1234567890123456','-123456789012345.67']) assert.ok(precisionRisk(value));
  for (const value of [null,'','0.0000000000001','123456789012345','invoice 1234567890123456']) assert.equal(precisionRisk(value),false);
});

test('one million rows in 1000 pages retain one result within a 1 MiB estimate', () => {
  const budget = new ResultBudget(1024*1024);
  for(let offset=0; offset<1_000_000; offset+=1000){
    const rows=Array.from({length:1000},(_,i)=>[i+offset,null,{items:[i,'']}]);
    budget.note('active',estimateResultBytes({rows,columns:[1,2,3]}));
    assert.equal(budget.size,1);
    assert.ok(budget.total < budget.budget);
  }
});

import { CheckedPages } from '../src/modules/database/checked-pages.ts';
import { comparePages } from '../src/modules/database/result-comparison.ts';
import { sanitizedPlan } from '../src/modules/database/sanitized-plan.ts';
import { diagramLayout, metadata, metadataDiff, filterIndexes, readLayout } from '../src/modules/database/metadata-inspection.ts';
import { refreshDelay, widgetDuration, widgetEstimate } from '../src/modules/database/widget-query.ts';

const sample = (rows: unknown[][]) => ({
  rows, columns: ['tenant','id','data'].map(name => ({name})),
  stats: {duration_ms:100,row_count:rows.length}, truncated:false,
});

test('comparison pairs compound keys, distinguishes SQL null, empty and missing, handles nested reorder', () => {
  const keys = ['tenant','id'];
  const a = sample([[1,3,null],[2,3,{a:[1,null],b:''}],[3,3,'']]);
  const b = sample([[2,3,{b:'',a:[1,null]}],[1,3,''],[3,3]]);
  const diff = comparePages(a,b,keys);
  assert.equal(diff.count,2);
  assert.deepEqual(diff.differences.map(d => [d.before,d.after]), [['NULL','""'],['""','Missing field']]);
  assert.throws(() => comparePages(a,b,['id']),/Duplicate/);
  assert.throws(() => comparePages(sample([[null,3,0]]),b,keys),/non-null/);
});

test('page return follows compound key identity, rejects duplicates and changed scope', () => {
  const keys = ['tenant','id'];
  const a = sample([[1,3,null],[2,3,{a:[1,null]}]]);
  const b = sample([[3,3,[]]]);
  const journey = (end: ReturnType<typeof sample>, scope='a') => {
    const memory = new CheckedPages();
    memory.move('a',0,null,a,[],new Set());
    assert.equal(memory.move('a',2,a,b,keys,new Set([1])).size,0);
    return [...memory.move(scope,0,b,end,keys,new Set())];
  };
  assert.deepEqual(journey(sample(a.rows.slice().reverse())),[0]);
  assert.deepEqual(journey(sample([a.rows[1],a.rows[1]])),[]);
  assert.deepEqual(journey(a,'b'),[]);
});

test('a plan share cannot contain SQL, identifiers, arbitrary raw operations or warning text', () => {
  const secret = 'private-customer';
  const body = sanitizedPlan({engine:'postgres',raw:{secret},root:{
    op:'Seq Scan',est_rows:122,detail:secret,object:secret,warnings:[secret],children:[{op:secret}],
  }});
  assert.match(body,/Seq Scan · 122/);
  assert.match(body,/Other operator/);
  assert.ok(!body.includes(secret));
});

test('matching widget schedules converge on a tick, slow badges reflect cadence, estimates distinguish scan rows', () => {
  const next = (ms:number) => refreshDelay('same',30,ms)+ms;
  assert.equal(next(30_000),next(30_010));
  assert.notEqual(next(30_000),refreshDelay('other',30,30_000)+30_000);
  assert.match(widgetDuration(11000,10).label,/Over interval/);
  assert.ok(!widgetDuration(130,10).slow);
  assert.equal(widgetEstimate({engine:'postgres',root:{op:'Sort',est_rows:7000},raw:null})?.rows,7000);
  assert.match(widgetEstimate({engine:'mysql',root:{op:'query_block',children:[{op:'ALL',est_rows:7000}]},raw:null})!.label,/output unknown/);
  assert.equal(widgetEstimate({engine:'clickhouse',root:{op:'Expression'},raw:null}),null);
});

test('schema comparisons report collation and only leading filter indexes', () => {
  const table = (collation:string) => ({
    name:'orders',kind:'table' as const,columns:[{name:'code',nullable:false,data_type:'VARCHAR',collation}],
    indexes:[{name:'region_code',columns:['region','code'],unique:false},{name:'code_id',columns:['code','id'],unique:true}],
    primary_key:['id'],foreign_keys:[],
  });
  const before = table('utf8mb4_general_ci');
  const after = table('utf8mb4_bin');
  assert.deepEqual(filterIndexes(before,'code'),['code_id']);
  assert.deepEqual(metadataDiff(metadata(before),metadata(after)),[{field:'Collation code',before:'utf8mb4_general_ci',after:'utf8mb4_bin'}]);
});

test('diagram reads layout independently and only reports missing relationships on complete graphs', () => {
  const graph = {
    schema:'shop',relationships:true,truncated:false,
    tables:[{name:'orders',id:'a',schema:'shop',kind:'table' as const,columns:[]}],
    edges:[{name:'buyer_fk',from_table:'orders',from_columns:['buyer'],to_schema:'shop',to_table:'customers',to_columns:['id']}],
  };
  const raw = JSON.stringify(diagramLayout(graph,new Map([['a',{x:2,y:3}],['obsolete',{x:1,y:1}]])));
  const loaded = readLayout({...graph,edges:[]},raw);
  assert.deepEqual([...loaded.positions],[['a',{x:2,y:3}]]);
  assert.deepEqual(loaded.removed,['orders (buyer) → shop.customers (id)']);
  assert.deepEqual(readLayout({...graph,truncated:true,edges:[]},raw).removed,[]);
});

import { CompletionRevisions } from '../src/lib/stores/database/completion-revision.ts';
import { toCompletions } from '../src/modules/database/completion-gate.ts';
import { EditorState } from '@codemirror/state';

test('a prior schema generation cannot be picked from an already open editor popup', async () => {
  const revisions = new CompletionRevisions();
  const current = revisions.capture('a');
  const unaffected = revisions.capture('b');
  let release!: () => void;
  const pending = revisions.refresh('a', () => new Promise<void>(resolve => { release=resolve; }));
  const inFlight = revisions.capture('a');
  await revisions.refresh('a',async () => {});
  const valid = revisions.capture('a');
  release();
  await pending;
  assert.equal(current(),false);
  assert.equal(inFlight(),false);
  assert.equal(valid(),true);
  assert.equal(unaffected(),true);
  let state = EditorState.create({doc:'us'});
  const view = { get state() { return state; }, dispatch: (spec: any) => { state = state.update(spec).state; } };
  for (const [revision, expected] of [[current,'us'],[valid,'users']] as const) {
    const [option] = toCompletions([{kind:'table',label:'users'}],revision);
    assert.equal(typeof option.apply,'function');
    if (typeof option.apply==='function') option.apply(view as never,option,0,2);
    assert.equal(state.doc.toString(),expected);
  }
  await assert.rejects(revisions.refresh('a',async () => { throw Error('unavailable'); }));
  assert.equal(valid(),false);
  assert.equal(revisions.capture('a')(),false);
});

import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { deferred, loadSource } from './sourceHarness.ts';
import { releasedStub } from '../src/lib/stores/db-result-budget.ts';
import { flattenPaths } from '../src/lib/jsonTree/expansion-plan.ts';
import { displayField } from '../src/modules/database/result-comparison.ts';
import * as dialect from '../src/lib/database/sql-dialect.ts';

const dbComponent = (file: string) => new URL('../src/modules/database/' + file, import.meta.url);

test('RecordDiff and keyed pages distinguish missing, NULL and empty strings inside nested arrays', () => {
  const file = dbComponent('RecordDiff.svelte');
  const { show } = componentFunctions(file, ['show'], { cellStr: String });
  // componentFunctions reads the instance script. Execute the exported module
  // script separately with the actual JSON path flattener.
  const source = readFileSync(file, 'utf8').split('<script module lang="ts">')[1].split('</script>')[0];
  const exports: Record<string, any> = {};
  runInNewContext(ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText, { exports, require: (name: string) => name.endsWith('expansion-plan') ? { flattenPaths } : { cellStr: String } });
  const rows = exports.diffRecords({ items: [{ value: null, old: '' }] }, { items: [{ value: '', new: null }] });
  assert.deepEqual(Array.from(rows, (r: any) => [r.path, r.kind, show(r.l, r.kind !== 'only-right'), show(r.r, r.kind !== 'only-left')]), [
    ['items.0.value', 'changed', 'NULL', '""'],
    ['items.0.old', 'only-left', '""', 'Missing field'],
    ['items.0.new', 'only-right', 'Missing field', 'NULL'],
  ]);
  assert.deepEqual([undefined, null, ''].map(displayField), ['Missing field', 'NULL', '""']);
});

test('ResultComparison matches compound keys across pages and refuses incomplete or ambiguous sources', () => {
  const source = sample([[1, 8, null], [2, 8, { nested: null }]]);
  const current = sample([[3, 8, null], [1, 8, '']]);
  const keys = ['tenant', 'id'];
  const view = componentFunctions(dbComponent('ResultComparison.svelte'), ['compare'], {
    source, current, keys, comparePages, summary: null, error: '',
  });
  view.compare();
  assert.deepEqual(view.summary.differences, [
    { key: '[1,8]', field: 'data', before: 'NULL', after: '""' },
    { key: '[2,8]', field: 'Row', before: 'Present', after: 'Missing' },
    { key: '[3,8]', field: 'Row', before: 'Missing', after: 'Present' },
  ]);
  const absent = { ...current, columns: current.columns.slice(0, 2) };
  assert.equal(comparePages(source, absent, keys).differences[0].after, 'Missing field');
  for (const invalid of [releasedStub(source), { ...source, masked: true }, { ...source, cells_truncated: true }]) {
    view.source = invalid;
    view.compare();
    assert.equal(view.summary, null);
    assert.match(view.error, /complete, unmasked/);
  }
  assert.throws(() => comparePages(source, current, []), /Select/);
  assert.throws(() => comparePages(source, current, ['absent']), /both/);
  assert.throws(() => comparePages(source, sample([[1]]), keys), /non-null/);
  assert.throws(() => comparePages(source, sample([[1, 8], [1, 8]]), keys), /Duplicate/);
  assert.throws(() => comparePages(source, { ...current, columns: [...current.columns, {name:'id'}] }, keys), /aliases/);
});

test('CellViewer preserves Raw, Local, UTC and epoch for explicit offsets without inferring a wall time zone', () => {
  const { timestampInfo, formatDateTime } = componentFunctions(dbComponent('CellViewer.svelte'), ['timestampInfo'], {});
  const utc = '2026-01-23T06:12:00.000Z';
  const ms = Date.parse(utc);
  for (const raw of ['2026-01-23T06:12:00Z', '2026-01-23 09:12:00+03', '2026-01-23T11:42:00+05:30',
    '2026-01-23T11:42:00+0530', '2026-01-23T02:42:00-0330', String(ms), String(ms / 1000)]) {
    const values = Object.fromEntries(timestampInfo(raw).items.map(({ k, v }: any) => [k, v]));
    assert.equal(values.Raw, raw);
    assert.equal(values['Local · ' + Intl.DateTimeFormat().resolvedOptions().timeZone], formatDateTime(new Date(ms)));
    assert.equal(values.UTC, utc);
    assert.equal(values['Epoch ms'], String(ms));
  }
  for (const raw of ['2026-01-23', '2026-01-23 09:12:00', '2026-01-23T09:12:00.232', '2026-01-23T09:12:00+2999']) {
    assert.equal(timestampInfo(raw), null);
  }
});

test('composite FK peek and Go to send the same quoted, read-only query and refuse ambiguous references', async () => {
  const { qid, valueLiteral } = componentFunctions(dbComponent('edit-sql.ts'),
    ['qid', 'valueLiteral', 'isExactIntegerCell', 'isIntegerType'], { ...dialect, isComplex: () => false });
  const fk = { columns:['org', 'user'], ref_columns:['tenant', 'id'], ref_schema:'people', ref_table:'staff' };
  const calls: any[] = [];
  const grid = componentFunctions(dbComponent('ResultsGrid.svelte'),
    ['fksForColumn', 'fkTargetSql', 'peekFk', 'buildCellMenuItems'], {
      qid, valueLiteral, engine:'postgres', detailRow:0, connectionId:'db', hosted:true,
      flow:{ editFks:[fk], scopeNode:() => 'shop', isEditableCell:() => false, pendingValue:() => undefined },
      database:{ connBase:String, selectedConnId:'db', tab:{ statement:'SELECT * FROM shop' },
        newTab:(sql: string) => calls.push(sql), runQuery:(...args: any[]) => calls.push(args) },
      liveRows:[["b'2", '9223372036854775807'], ['a', null]],
      result:{ columns:[{ name:'org' }, { name:'user', type_hint:'bigint' }] },
      api:{ post:(...args: any[]) => calls.push(args) },
      gridValue:(_: unknown, _ci: number, v: unknown) => v, shortLabel:String,
      binaryFilterOff:() => ({}), buildFilteredQuery:() => null,
    });
  const goTo = () => grid.buildCellMenuItems(1, grid.liveRows[grid.detailRow][1], grid.detailRow)
    .find((item: any) => item.label?.includes('Go to'));
  const sql = `SELECT * FROM "people"."staff" WHERE "tenant" = 'b''2' AND "id" = 9223372036854775807 LIMIT 1`;
  await grid.peekFk(1);
  goTo().action();
  assert.deepEqual(JSON.parse(JSON.stringify(calls)), [
    ['db/query', { statement:sql, node:'shop', read_only:true }], sql,
    [sql, 'shop', { readOnly:true, strictReadOnly:true }],
  ]);
  function blocked() {
    assert.equal(grid.peekFk(1), null);
    assert.equal(goTo(), undefined);
  }
  for (const flag of ['masked', 'cells_truncated']) {
    grid.result[flag] = true;
    blocked();
    grid.result[flag] = false;
  }
  grid.detailRow = 1;
  blocked();
  grid.detailRow = 0;
  grid.result.columns.push({ name:'user' });
  blocked();
  grid.result.columns.pop();
  for (const bad of [{ ref_columns:['id'] }, { ref_columns:['id','id'] }, { columns:['user','user'] }, { columns:['absent','user'] }]) {
    grid.flow.editFks = [{ ...fk, ...bad }];
    blocked();
  }
  assert.equal(calls.length, 3);
});

test('ambiguous PostgreSQL hits request the active node search path and discard stale replies and errors', async () => {
  const { ambiguousLookup } = componentFunctions(dbComponent('SchemaTree.svelte'), ['ambiguousLookup'], {});
  const hits = [{name:'orders', path:'staging.orders'}, {name:'orders', path:'public.orders'}];
  assert.equal(ambiguousLookup('postgres', hits), true);
  assert.equal(ambiguousLookup('postgres', hits.slice(1)), false);
  assert.equal(ambiguousLookup('mysql', hits), false);
  for (const change of ['none', 'database', 'connection', 'access', 'profile', 'unmount', 'stale-error']) {
    const query = deferred<unknown>();
    let revision = 0;
    const args: any[] = [];
    const database = {
      selectedConn:{ id:'db', kind:'postgres' }, selectedConnId:'db', connBase:String,
      activeDb:'shop', accessEpoch:0,
    };
    const view = componentFunctions(dbComponent('SearchPath.svelte'), ['inspect'], {
      AbortController, ctl:undefined, database, loading:false, path:'old', error:'', loadErrorText:String,
      connectionList:{ captureRevision:() => { const start = revision; return () => revision === start; } },
      api:{ post:(...input: any[]) => { args.push(...input); return query.promise; } },
    });
    const pending = view.inspect();
    assert.equal(view.path, '');
    assert.equal(args[0], 'db/query');
    assert.deepEqual({ ...args[1] }, { node:'shop', statement:'SHOW search_path', read_only:true });
    assert.equal(args[2], view.ctl.signal);
    if (change === 'unmount') view.ctl.abort();
    if (change === 'profile') revision++;
    if (change === 'connection') database.selectedConnId = 'other';
    if (change === 'database') database.activeDb = 'other';
    if (change === 'access' || change === 'stale-error') database.accessEpoch++;
    if (change === 'stale-error') query.reject(new Error('private'));
    else query.resolve({ rows:[['shop, public']] });
    await pending;
    assert.equal(view.path, change === 'none' ? 'shop, public' : '', change);
    assert.equal(view.error, '');
    assert.equal(view.loading, false);
  }
});

test('grid filters isolate six scope dimensions, update and restore copies without SQL, evict and purge on logout', () => {
  let notify!: (event: { type:string; identity:boolean }) => void;
  const { filterPresetScope, filterPresetItems } = loadSource(dbComponent('grid-presets.ts'), {
    '../../lib/toast.svelte': { toasts:{ info() {} } },
    '../../lib/stores/resource-access.svelte': { resourceAccess:{ subscribe:(fn: typeof notify) => { notify = fn; } } },
  });
  const dimensions = ['alice', 'project', 4, 'db', 'shop', 'id,customer'];
  const scope = filterPresetScope(...dimensions);
  const grid = componentFunctions(dbComponent('ResultsGrid.svelte'), ['setColFilters'], {
    colFilterTimer:null, colFilters:{}, colFiltersInput:{},
    database:{ runQuery:() => assert.fail('Restoring filters must never execute SQL') },
  });
  const filters = { 1:'amy' };
  const items = (key: string) => filterPresetItems(key, filters, grid.setColFilters);
  assert.equal(items(scope)[1].disabled, true);
  items(scope)[0].action();
  for (let i = 0; i < dimensions.length; i++) {
    const other = filterPresetScope(...dimensions.map((v, j) => i === j ? (i === 2 ? 5 : 'other') : v));
    assert.equal(items(other)[1].disabled, true);
  }
  filters[1] = 'eve';
  items(scope)[1].action();
  assert.equal(grid.colFiltersInput[1], 'amy');
  grid.colFiltersInput[1] = 'mutated';
  items(scope)[1].action();
  assert.equal(grid.colFilters[1], 'amy');
  assert.match(items(scope)[0].label, /Update/);
  items(scope)[0].action();
  items(scope)[1].action();
  assert.equal(grid.colFilters[1], 'eve');
  items(scope)[2].action();
  assert.equal(items(scope)[1].disabled, true);
  for (let i = 0; i <= 40; i++) items(String(i))[0].action();
  assert.equal(items('0')[1].disabled, true);
  assert.equal(items('1')[1].disabled, false);
  const stale = items('40');
  notify({ type:'reset', identity:true });
  grid.setColFilters({});
  stale[0].action();
  stale[1].action();
  assert.equal(items('40')[1].disabled, true);
  assert.equal(items('1')[1].disabled, true);
  assert.equal(grid.colFilters[1], undefined);
});

test('SchemaTree loads Redis only after selecting a key type, surfaces import failures and drops stale actions', async () => {
  for (const mode of ['ready', 'unavailable', 'stale']) {
    const database = { selectedConnId:'redis', accessEpoch:1, openInNewTab:(cmd: string) => opened.push(cmd) };
    const opened: string[] = [], errors: string[] = [];
    const modules = mode === 'unavailable' ? {} : { './edit-redis': { newKeyCommand:() => 'SET sample "value" NX' } };
    const handler = componentFunctions(dbComponent('SchemaTree.svelte'), ['newKeyMenu'], {
      database, ctxMenu:{ show:(_: unknown, items: any[]) => items[0].action() },
      confirmer:{ promptText:async () => { if (mode === 'stale') database.accessEpoch++; return 'sample'; } },
      toastError:(title: string) => errors.push(title), setTimeout:(fn: () => void) => fn(),
    }, modules);
    handler.newKeyMenu({}, { id:'keyspace:1' });
    await new Promise<void>(resolve => setImmediate(resolve));
    assert.deepEqual(errors, mode === 'unavailable' ? ['Couldn’t load the key editor'] : []);
    assert.deepEqual(opened, mode === 'ready' ? ['SET sample "value" NX'] : []);
  }
});
