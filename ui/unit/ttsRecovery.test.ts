import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import { keepIfSame } from '../src/lib/quietRead.ts';
import * as presetHelpers from '../src/modules/design-hall/tts/ttsPresets.ts';

const url = (name:string) => new URL('../src/modules/design-hall/tts/'+name, import.meta.url);
const provider = { id:'one', enabled:true, ready:true };
const first = { id:'a', title:'A' };
const second = { id:'b', title:'B' };
const script = 'first\nsecond\nthird';
const lines = presetHelpers.parseDialogueScript(script);

function studio(api:Record<string,unknown> = {}, state:Record<string,unknown> = {}) {
  const mapi = {
    listTtsProviders:async()=>[provider], listTtsClips:async()=>[first,second],
    deleteTtsClip:async()=>{}, synthesizeTts:async({text}:{text:string})=>({id:text,title:text}), ...api,
  };
  const helpers = loadSource(url('ttsStudioHelpers.ts'),{
    '../../../lib/api/media':mapi, '../../../lib/loadError':{loadErrorText:String}, './ttsPresets':presetHelpers,
  });
  const notices:string[]=[];
  const note=(msg:string)=>notices.push(msg);
  return componentFunctions(url('TtsStudioPage.svelte'), [
    'runBatchLines','resumeBatch','synthesizeOne','requestBatchStop','loadAll','loadOlderClips','sync',
    'deleteClip','clearActiveAudio','loadVoices','applyPreset','saveCurrentAsPreset','addClip',
  ], {
    ...helpers, ...presetHelpers, keepIfSame, voicesRev:0, loadedClipId:null, activeAudioUrl:null, activeAudioBlob:null, audioError:null, loadingAudio:false, mapi, notices, loadErrorText:String,
    toasts:{success:note,warn:note,error:note,info:note}, toastError:note, plural:(n:number)=>String(n),
    wsId:'W', disposed:false, loadSeq:0, voiceSeq:0, audioSeq:0, audioAbort:null,
    providers:[provider], providerById:new Map([['one',provider]]), activeProvider:provider,
    voiceId:'wanted', providerId:'one', speed:1, format:'wav', characterName:'', title:'',
    pendingPresetVoice:null, presetProvider:'', initial:null, activePresetId:null, voices:[], presets:[],
    loadingVoices:false, voicesError:null, activeProviderIssue:null, blockingProviderIssue:null,
    stoppedBatchLines:[], failedBatchLines:[], batchSummary:null, batchProgress:null,
    scriptText:script, batchMode:true, generating:false, batchStopping:false, batchStopRequested:false,
    loadingInit:false, initError:null, loadingMoreClips:false, hasMoreClips:true, clipLimit:50, clips:[first], selectedClipId:'a',
    selectClip:async()=>{}, audioCache:{delete(){}}, confirmer:{ask:async()=>true,promptText:async()=>'Hero'},
    ...state,
  });
}

test('resuming after a partial batch keeps failed lines available to retry', async()=>{
  const s=studio({}, {failedBatchLines:[{line:lines[0],error:'unavailable'}],stoppedBatchLines:lines.slice(1)});
  await s.resumeBatch(s.stoppedBatchLines);
  assert.equal(s.clips.length,3);
  assert.equal(s.failedBatchLines[0]?.line.text,'first');
  assert.equal(s.stoppedBatchLines.length,0);
});
test('retrying just the failed lines keeps the paused tail', async()=>{
  const s=studio({}, {failedBatchLines:[{line:lines[0],error:'unavailable'}],stoppedBatchLines:lines.slice(1)});
  await s.resumeBatch([lines[0]]);
  assert.equal(s.clips.length,2);
  assert.equal(s.failedBatchLines.length,0);
  assert.deepEqual(Array.from(s.stoppedBatchLines,(l:any)=>l.index),[2,3]);
});
test('editing a script during synthesis cannot resurrect retry for the previous text',async()=>{
  const gate=deferred<never>();
  const s=studio({synthesizeTts:()=>gate.promise});
  const pending=s.runBatchLines('W',lines.slice(0,1));
  await new Promise(resolve=>setImmediate(resolve));
  s.scriptText='different';
  gate.reject(Error('offline')); await pending;
  assert.equal(s.failedBatchLines.length,0);
  assert.equal(s.batchSummary,null);
});
test('a destroyed page stops sending remaining lines even after returning to the same workspace',async()=>{
  const gate=deferred<typeof first>(); let calls=0;
  const s=studio({synthesizeTts:()=>{ calls++;return gate.promise; }});
  const pending=s.runBatchLines('W',lines);
  await new Promise(resolve=>setImmediate(resolve));
  s.disposed=true;
  gate.resolve(first); await pending;
  assert.equal(calls,1);
  assert.equal(s.notices.length,0);
});
test('batch uses the provider and voice selected when Generate was pressed',async()=>{
  const gate=deferred<any[]>(), writes:any[]=[];
  const s=studio({listTtsVoices:()=>gate.promise,synthesizeTts:async(req:any)=>{writes.push(req);return first;}},{
    presets:[{id:'hero',name:'Hero',provider_id:'two',voice_id:'voice-two'}],
    providerById:new Map([['one',provider],['two',{...provider,id:'two'}]]),
  });
  const pending=s.runBatchLines('W',presetHelpers.parseDialogueScript('Hero: hello\nplain'));
  s.providerId='two'; s.voiceId='other';
  gate.resolve([]); await pending;
  assert.deepEqual(writes.map(({provider_id,voice_id})=>[provider_id,voice_id]),[['two','voice-two'],['one','wanted']]);
});
test('stale older-clips page cannot resurrect a deleted clip',async()=>{
  const gate=deferred<any[]>();
  const s=studio({listTtsClips:()=>gate.promise});
  const pending=s.loadOlderClips();
  await s.deleteClip(first);
  gate.resolve([first,second]); await pending;
  assert.deepEqual(Array.from(s.clips,(c:any)=>c.id),['b']);
});
test('synthesis overlapping history refresh never drops or duplicates a new clip',async()=>{
  for(const included of [false,true]){
    const post=deferred<typeof second>(), read=deferred<any[]>();
    const s=studio({synthesizeTts:()=>post.promise,listTtsClips:()=>read.promise},{batchMode:false});
    const write=s.synthesizeOne(), load=s.loadAll();
    await new Promise(resolve=>setImmediate(resolve));
    if(included){read.resolve([second,first]);await load;post.resolve(second);}
    else {post.resolve(second);await write;read.resolve([first]);}
    await Promise.all([write,load]);
    assert.deepEqual(Array.from(s.clips,(c:any)=>c.id),['b','a']);
  }
});
test('provider refresh keeps the selected voice when available',async()=>{
  const s=studio({listTtsVoices:async()=>[{id:'other'},{id:'wanted'}]});
  await s.loadAll(); await s.loadVoices('one');
  assert.equal(s.voiceId,'wanted');
});
test('a failed preset write is not reported as saved',async()=>{
  const s=studio({}, {saveCharacterPresets:()=>false});
  await s.saveCurrentAsPreset();
  assert.equal(s.notices.includes('Saved character preset'),false);
  assert.equal(s.presets.length,0);
});
test('preset persistence reports unavailable storage and quota errors',()=>{
  const m=loadSource(url('ttsPresets.ts'),{},{localStorage:{setItem(){throw Error('quota')}}});
  assert.equal(m.saveCharacterPresets('W',[]),false);
  assert.equal(m.saveCharacterPresets(null,[]),false);
});
test('Unicode speaker names select the matching preset instead of the default provider',()=>{
  const [line]=presetHelpers.parseDialogueScript('גיבור: hello');
  assert.equal(line.character,'גיבור');
  assert.equal(line.text,'hello');
});
test('automatic single and dialogue clip titles cannot split Unicode surrogate pairs',async()=>{
  let title='';
  const s=studio({synthesizeTts:async(req:any)=>{title=req.title;return second;}},{batchMode:false, scriptText:'a'.repeat(47)+'🎼'});
  await s.synthesizeOne();
  assert.equal(title,s.scriptText);
  const [line]=presetHelpers.parseDialogueScript('b'.repeat(31)+'🎼');
  assert.equal(line.suggestedTitle,line.text);
});

test('late preset lookup cannot choose a different provider’s voice on switch',async()=>{
  const gate=deferred<any[]>();
  const s=studio({listTtsVoices:(name:string)=>name==='one'?gate.promise:Promise.resolve([{id:'new'},{id:'wanted'}])},
    {pendingPresetVoice:'wanted',presetProvider:'one'});
  const old=s.loadVoices('one');
  s.providerId='two';
  await s.loadVoices('two');
  gate.resolve([{id:'wanted'}]); await old;
  assert.equal(s.voiceId,'new');
});

test('the last history page respects the server clip cap',async()=>{
  const s=studio({listTtsClips:async()=>Array.from({length:200},(_,i)=>({id:String(i)}))},{clipLimit:150});
  await s.loadOlderClips(); assert.equal(s.hasMoreClips,false);
});

test('a narration draft is isolated across workspace and user switches',()=>{
  const {voiceDraft}=loadSource(url('voiceDraft.ts'),{});
  const scope=JSON.stringify(['person','person','alpha']);
  voiceDraft(scope).remember({scriptText:'private'});
  assert.equal(voiceDraft(JSON.stringify(['person','person','beta'])).initial,undefined);
  assert.equal(voiceDraft(JSON.stringify(['person','other','alpha'])).initial,undefined);
  assert.equal(voiceDraft(scope).initial.scriptText,'private');
});
test('a clip made elsewhere joins the list; the script, voice and playing clip stay',async()=>{
  const s=studio({listTtsClips:async()=>[second,first]});
  await s.sync();
  assert.deepEqual(Array.from(s.clips,(c:any)=>c.id),['b','a']);
  assert.equal(s.selectedClipId,'a');
  assert.equal(s.voiceId,'wanted');
  assert.equal(s.scriptText,script);
  assert.equal(s.voicesRev,0,'the voices are not read again');
  assert.equal(s.loadingInit,false);
});
test('a provider changed elsewhere reads its voices again and keeps the chosen one',async()=>{
  const s=studio({listTtsProviders:async()=>[{...provider,name:'renamed'}],listTtsVoices:async()=>[{id:'other'},{id:'wanted'}]});
  await s.sync();
  assert.equal(s.voicesRev,1);
  await s.loadVoices('one');
  assert.equal(s.voiceId,'wanted');
});
test('a clip deleted elsewhere leaves the list',async()=>{
  const s=studio({listTtsClips:async()=>[second]},{clips:[first,second]});
  await s.sync();
  assert.deepEqual(Array.from(s.clips,(c:any)=>c.id),['b']);
});
