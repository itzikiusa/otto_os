import { test } from 'node:test';
import assert from 'node:assert/strict';
import { unreviewableGrants, approvalGroups, explainRules, filterHistory, presetStatus, redactedTeamReview, suggestedScope } from '../src/lib/accessReview.ts';
import type { AccessRule, AccessRole, AccessSubjects, AccessHistory } from '../src/lib/api/types';

const rule: AccessRule = {
  id: 'u', subject_kind: 'user', subject_id: 'alice', effect: 'allow',
  operations: ['invoke','discover'], children: null, grantable_operations: [], metadata: {preset_id: 'reader'},
};
const deny: AccessRule = {
  ...rule, id: 'd', effect:'deny', subject_kind:'group', subject_id:'ops', children:['payroll'],
};
const subjects: AccessSubjects = {
  users:[{id:'alice', display_name:'Alice', username:'alice'}],
  groups:[{id:'ops',name:'Operators',created_at:'',updated_at:'',description:null}],
  roles:[],
};
const event: AccessHistory = {
  user_id:'alice', session_id:'agent1', tool:'view', at:'2026-12-12', decision:'approved', succeeded:true, would_allow:true,
};

test('explain a winning group deny without attributing a losing grant', () => {
  const decision = {allowed:false, reason:'explicit_deny', matched_rule_ids:['d'], mode:'enforced' as const};
  assert.deepEqual(explainRules(decision,[rule,deny],subjects),['Rule 2 · Group · Operators · Deny · payroll']);
  assert.deepEqual(explainRules({...decision, matched_rule_ids:[]},[rule,deny],subjects),[]);
});
test('preset provenance compares operation sets including delegation and never guesses an origin', () => {
  const role: AccessRole = {id:'reader',name:'Reader',kind:'mcp_server',operations:['discover','invoke'],grantable_operations:[],
    description:null,created_at:'',updated_at:''};
  assert.match(presetStatus(rule,[role]),/Matches/);
  assert.match(presetStatus(rule,[{...role,grantable_operations:['invoke']}]),/Differs/);
  assert.match(presetStatus(rule,[]),/deleted/);
  assert.equal(presetStatus({...rule,metadata:null},[role]),'');
});
test('proposed exact scope excludes errors, new denials, unrelated actors and out-of-scope calls', () => {
  const events = [event, {...event,tool:'edit',succeeded:false}, {...event,tool:'delete',would_allow:false},
    {...event,tool:'manage',user_id:'bob'}, {...event,tool:'recent',session_id:'agent2'}];
  assert.deepEqual(suggestedScope(rule,events),['recent','view']);
  assert.deepEqual(suggestedScope({...rule,children:['view','old']},events),['view']);
  assert.deepEqual(suggestedScope(deny,events),[]);
  assert.deepEqual(suggestedScope({...rule,subject_kind:'group'},events),[]);
  assert.deepEqual(filterHistory(events,'alice','agent1'),events.slice(0,3));
});
test('team JSON exports an allowlist, ignoring identifiers and later sensitive fields', () => {
  const data = {name:'secret-team',same_members:'secret-duplicate',id:'secret-id',as_of:'2026-12-12',members:3,rules:[
    {name:'secret-db',kind:'connection' as const,mode:'enforced' as const,effect:'allow' as const,children:3,
      revision:4,operations:['discover'],delegation:[],expired:false,note:'secret-note',id:'secret-rule',
      subject_id:'secret-person',credential_connection_id:'secret-profile',child_names:['secret-schema'],password:'secret-credential'}]};
  const text=JSON.stringify(redactedTeamReview(data));
  assert.doesNotMatch(text,/secret|revision/);
  assert.match(text,/"named_children":3/);
  const future = {...data,rules:[{...data.rules[0],children:['secret-schema'] as unknown as number}]};
  assert.doesNotMatch(JSON.stringify(redactedTeamReview(future)),/secret/);
});
test('multi-target reviews retain independent approval, freeze and profile blockers by owner and environment', () => {
  const resource = {name:'main', environment:'prod',owner:'kim',freeze:true,read_only:false};
  const groups = approvalGroups({more:false,direct:[],pending:[
    {id:'p',eligible:false,resources:[resource,{...resource,owner:'alex',freeze:false,read_only:true}]},
    {id:'q',eligible:true,resources:[{...resource,environment:'dev'}]},
  ]});
  assert.deepEqual(groups.map(([name])=>name),['dev · @kim','prod · @alex','prod · @kim']);
  assert.equal(groups[1][1][0].readOnly,true);
  assert.equal(groups[2][1][0].eligible,false);
  assert.equal(groups[2][1][0].freeze,true);
});

test('a submission grant needs a different eligible human on the same database before a change exists', () => {
  const yes = {allowed:true, reason:'explicit_allow', mode:'enforced' as const, matched_rule_ids:[]};
  const no = {...yes,allowed:false,reason:'explicit_deny'};
  const alice = {user_id:'a',display_name:'Alice',before:{},after:{change_submit:yes,change_approve:yes},
    children:[{child:'ledger',before:{},after:{change_submit:yes,change_approve:yes}}]};
  const bob = {user_id:'b',display_name:'Bob',before:{},after:{change_submit:no,change_approve:yes},
    children:[{child:'ledger',before:{},after:{change_submit:no,change_approve:no}}]};
  assert.deepEqual(unreviewableGrants([alice,bob]),[{child:'ledger',name:'Alice'}]);
  assert.equal(unreviewableGrants([alice]).length,2);
  assert.deepEqual(unreviewableGrants([bob]),[]);
});

test('two actors sharing a session keep independent scope previews and failed or denied calls cannot widen either grant', () => {
  const records: AccessHistory[] = [
    { ...event, decision: 'auto_approved', tool: 'read' },
    { ...event, tool: 'write', would_allow: false, session_id: 'agent2' },
    { ...event, tool: 'erase', decision: 'denied', succeeded: false },
    { ...event, tool: 'failed', decision: 'allowed', succeeded: false, session_id: null },
    { ...event, user_id: 'bob', tool: 'archive' },
  ];
  const saved = structuredClone({ rule, records });
  assert.deepEqual(suggestedScope(rule, records), ['read']);
  assert.deepEqual(suggestedScope({ ...rule, subject_id: 'bob' }, records), ['archive']);
  assert.deepEqual(filterHistory(records, 'alice', 'agent1').map(r => r.tool), ['read', 'erase']);
  assert.deepEqual(filterHistory(records, 'bob', 'agent1').map(r => r.tool), ['archive']);
  assert.deepEqual(filterHistory(records, 'bob', 'agent2'), []);
  assert.deepEqual(filterHistory(records, '', null).map(r => r.tool), ['failed']);
  assert.deepEqual(filterHistory(records, '', ''), records);
  assert.deepEqual({ rule, records }, saved);
});

test('a missing resource owner remains separate from named owners and does not drop a pending request', () => {
  const base = { name: 'Main', environment: 'prod', freeze: false, read_only: false };
  const inventory = { direct: [], more: false, pending: [
    { id: 'a', eligible: true, resources: [{ ...base, owner: 'reader' }, { ...base, owner: null }] },
    { id: 'b', eligible: false, resources: [{ ...base, owner: 'reader' }] },
  ] };
  const before = structuredClone(inventory);
  const groups = new Map(approvalGroups(inventory));
  assert.deepEqual(groups.get('prod · @reader')?.map(r => r.id), ['a', 'b']);
  assert.deepEqual(groups.get('prod · Owner unavailable')?.map(r => r.id), ['a']);
  assert.deepEqual(inventory, before);
});
