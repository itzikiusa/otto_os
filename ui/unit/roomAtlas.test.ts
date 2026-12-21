/// <reference lib="dom" />
import {test} from 'node:test';
import {loadSource} from './sourceHarness.ts';
import * as capturePolicy from '../src/modules/rooms/recap-capture-policy.ts';
import assert from 'node:assert/strict';
import type {RoomSnapshot, RoomMember, RoomAction} from '../src/lib/api/room-types.ts';
import {inputOwner, latestMention, normalizedPoint} from '../src/modules/rooms/room-state.ts';
import {approvedRegion, allocateVideoBudget, protectVoice, voiceProgress} from '../src/modules/rooms/room-media-policy.ts';
import {approvedAudioSources} from '../src/modules/rooms/recap-capture-policy.ts';
import {RoomMediaClient} from '../src/modules/rooms/room-media.ts';
import {reviewText, excerptTask} from '../src/modules/rooms/recap-review.ts';
import {componentFunctions} from './componentFunctions.ts';

function fixture():RoomSnapshot {
  const host:RoomMember={id:'m1',name:'Lee',role:'host',admission:'admitted',generation:1,connected:true,control_requested:false,
    audio_joined:true,muted:false,room_muted:false,presenter_requested:false,presenter_allowed:true};
  return {room_id:'A',member_id:'m1',admission:'admitted',owner_member_id:'m1',host_member_id:'m1',driver_member_id:'m2',grant_epoch:4,
    members:[host,{...host,id:'m2',name:'Jae',role:'editor',presenter_allowed:false}],
    recap:{id:'review',state:'capturing',epoch:2,reason:null,started_at:null,pending_jobs:0,speech_only:true,consented_member_ids:['m1']}};
}

test('room A keeps its owner across a partition and the former editor cannot type on the new connection',()=>{
  const room=fixture();
  const frame=componentFunctions(new URL('../src/modules/rooms/RoomPage.svelte',import.meta.url),['terminalFrame'],{room,canType:false});
  assert.equal(inputOwner(room,true),'Jae controls the terminal');
  assert.equal(inputOwner(room,false),'Terminal input paused · checking control');
  assert.equal(frame.terminalFrame({type:'input',data:'YQ=='}),null);
  room.driver_member_id='m1'; room.grant_epoch=6; room.members![1].generation++;
  assert.equal(inputOwner(room,true),'Lee (you) controls the terminal');
  frame.canType=true;
  assert.equal(frame.terminalFrame({type:'resize',cols:80,rows:32}).grant_epoch,6);
  assert.equal(room.room_id,'A'); assert.equal(room.members![1].role,'editor');
});

test('private pane and notification pixels are excluded, and portrait coordinates match the contained image',()=>{
  const region=approvedRegion(1280,720,[0,25,10,0]);
  assert.deepEqual(region,{x:0,y:72,w:960,h:648,width:960,height:648});
  assert.equal(approvedRegion(1280,720,[50,50,0,0]),null);
  assert.equal(approvedRegion(1280,720,[0,0,-1,0]),null);
  assert.deepEqual(normalizedPoint(500,250,{left:0,top:0,width:1000,height:500},360,720),{x:.5,y:.5});
  assert.equal(normalizedPoint(120,250,{left:0,top:0,width:1000,height:500},360,720),null);
});

test('recap only accepts distinct tracks from opted-in members of the current generation',()=>{
  const room=fixture();
  const sources=new Map(room.members!.map(m=>{
    const track={} as MediaStreamTrack;
    return [m.id,{memberId:m.id,generation:m.generation,stream:{getAudioTracks:()=>[track]} as MediaStream}];
  }));
  assert.deepEqual([...approvedAudioSources(room,sources).keys()],['m1']);
  room.recap!.consented_member_ids.push('m2');
  assert.equal(approvedAudioSources(room,sources).size,2);
  room.members![1].generation++;
  assert.deepEqual([...approvedAudioSources(room,sources).keys()],['m1']);
  sources.get('m2')!.stream=sources.get('m1')!.stream;
  assert.equal(approvedAudioSources(room,sources).size,0);
  room.recap!.state='paused';
  assert.equal(approvedAudioSources(room,sources).size,0);
});

test('constrained senders yield bandwidth to voice first and recover at larger capacity',()=>{
  const [b]=allocateVideoBudget([{key:'source',viewerId:'m2',tier:'full',width:1920,height:1080}]);
  assert.equal(protectVoice(b,150000,1).active,false);
  const reduced=protectVoice(b,600000,2);
  assert.equal(reduced.maxFramerate,2);
  assert.ok(reduced.maxBitrate*2+128000<=600000*.85);
  assert.equal(protectVoice(b,4000000,1).maxBitrate,2000000);
});

test('a viewer without presentation permission cannot publish a stream even after reconnect',async()=>{
  const room=fixture();room.member_id='m2';room.members![1].role='viewer';
  const sent:RoomAction[]=[];
  const client=new RoomMediaClient({memberId:'m2',send:action=>sent.push(action)});
  client.update(room);
  client.disconnect();
  room.members![1].generation++;
  client.update(room);
  await client.startPresentation({} as MediaStream);
  assert.equal(sent.some(a=>a.type==='start_present'),false);
  client.dispose();
});

test('mentions select only the latest unread whole name from someone else after reconnect',()=>{
  const room=fixture();
  room.messages=['hello @Lee','@lee!','@Leeann','@Lee'].map((text,i)=>({text,seq:i+1,nonce:String(i),name:'Jae',created_at:'',member_id:i===3?'m1':'m2'}));
  room.members![0].generation++;
  assert.equal(latestMention(room,0),2);
  assert.equal(latestMention(room,2),null);
});

test('review copy keeps commitments separate, links decisions and includes attribution corrections',()=>{
  const result=reviewText({actions:['Fix','Test'],decisions:[],open_questions:[],coverage:[],overview:'Review',source_event_ids:[5]},
    {speakers:{5:'Lee'},decisions:[{seq:5,text:'Ship'}],accepted:['Test']});
  assert.match(result,/#5 · Ship/); assert.match(result,/#5 · Lee/);
  assert.match(result,/Accepted commitments\n\nTest\n\nProposed actions\n\nFix/);
});

test('workspace excerpt is quoted, redacted, paused and has no delivery destination',()=>{
  const task=excerptTask(15,'ping lee@example.test\npassword=sample\n/Users/someone/private\nhttps://test.example/token');
  assert.equal(task.enabled,false); assert.equal(task.destination.type,'none');
  assert.doesNotMatch(task.prompt,/sample|someone|example/);
  assert.match(task.prompt,/> ping \[email removed\]/);
});

test('session link revocation previews the impact and refuses a stale workspace action',async()=>{
  let close!:()=>void;
  const calls:string[]=[];
  const row={session_id:'A',id:'123456789',label:'Review team',role:'viewer'};
  const view=componentFunctions(new URL('../src/modules/rooms/SessionLinks.svelte',import.meta.url),['revoke'],{
    sessionId:'A',rows:[row],busy:false,live:true,error:'',api:{del:(url:string)=>calls.push(url)},
    confirmer:{ask:(message:string)=>{assert.match(message,/Review team.*viewer.*loses access/);return new Promise<boolean>(r=>{close=()=>r(true);});}},
  });
  const pending=view.revoke(row);view.sessionId='B';close();await pending;
  assert.equal(calls.length,0);
});

test('mixed tracks stop the whole local interval and request a single room pause, even before the snapshot arrives',()=>{
  const {RoomRecapCapture}=loadSource(new URL('../src/modules/rooms/recap-capture.ts',import.meta.url),{
    './recap-capture-policy.ts':capturePolicy,'./recap-client':{recapRequest:async()=>({})},
  }) as typeof import('../src/modules/rooms/recap-capture.ts');
  const room=fixture();
  const mixed=new Map(room.members!.map(m=>[m.id,{memberId:m.id,generation:m.generation,
    stream:{getAudioTracks:()=>[{id:'mixed-track'}]} as unknown as MediaStream}]));
  let pauses=0, reads=0;
  const capture=new RoomRecapCapture(()=>mixed,()=>{reads++;return new Map()},()=>{},()=>{pauses++;});
  try {
    capture.update(room,true);
    capture.update(room,true);
    assert.equal(pauses,1);
    assert.equal(reads,0);
  } finally {capture.dispose();}
});

test('default media environment cannot bypass the private preview',async()=>{
  const room=fixture();
  const sent: RoomAction[]=[];
  let called=false;
  const previous=Object.getOwnPropertyDescriptor(navigator,'mediaDevices');
  Object.defineProperty(navigator,'mediaDevices',{configurable:true,value:{getDisplayMedia(){called=true;}}});
  const client=new RoomMediaClient({memberId:'m1',send:a=>sent.push(a)});
  try {
    client.update(room);
    await client.startPresentation();
    assert.equal(called,false);
    assert.equal(sent.some(a=>a.type==='start_present'),false);
  } finally {
    client.dispose();
    if(previous)Object.defineProperty(navigator,'mediaDevices',previous);
    else Reflect.deleteProperty(navigator,'mediaDevices');
  }
});

test('audio progress counts only current audio peers and stays independent from video-only reconnections',()=>{
  const room=fixture(), members=room.members!;
  const currentMix=(m:RoomMember)=>m.generation===1;
  members.push({...members[1],id:'video',audio_joined:false,generation:2});
  assert.equal(voiceProgress(members,'m1','m1',currentMix),'connected');
  members[1].generation++;
  assert.equal(voiceProgress(members,'m1','m1',currentMix),'0 of 1 connected');
  assert.equal(voiceProgress(members,'m2','m1',currentMix),'connected');
  members[1].audio_joined=false;
  assert.equal(voiceProgress(members,'m1','m1',currentMix),'waiting for others');
});

test('transcript only preserves the next cursor on a fully filtered page, without showing the original draft',async()=>{
  const calls:string[]=[];
  const view=componentFunctions(new URL('../src/modules/rooms/RecapPanel.svelte',import.meta.url),['load','sameBody','readRevision'],{
    recapId:'archive',transcriptOnly:true,detail:null,error:'',revision:null,loadedAfter:null,loadErrorText:(e:Error)=>{throw e;},request:0,after:0,live:true,loading:false,loadingBody:false,
    recapRequest:async(url:string)=>{
      if(url.endsWith('/revision'))return {events_revision:'1',draft_revision:'a',metadata:{status:'stopped'}};
      calls.push(url);
      return url.includes('after=0&')?{events:[],next_cursor:100,draft:null}:{events:[{seq:101,payload:{type:'speech'}}],next_cursor:null,draft:null};
    },
  });
  assert.equal(await view.load(),true);
  assert.equal(view.detail.events.length,0);
  assert.equal(view.detail.draft,null);
  assert.equal(view.detail.next_cursor,100);
  view.after=view.detail.next_cursor;
  assert.equal(await view.load(),true);
  assert.equal(view.detail.events[0].seq,101);
  assert.equal(view.detail.next_cursor,null);
  assert.deepEqual(calls,[0,100].map(after=>'/room-recaps/archive?after='+after+'&limit=100&transcript_only=true'));
});

test('excerpt save failure keeps edited text and retries only once in the intended workspace',async()=>{
  const calls:ReturnType<typeof excerptTask>[]=[];
  const view=componentFunctions(new URL('../src/modules/rooms/RecapExcerpt.svelte',import.meta.url),['attach'],{
    seq:4,error:'',workspace:{id:'w1'},excerpt:'Note\ntoken=private',saved:false,saving:false,excerptTask,
    loadErrorText:()=> 'Offline',scheduledTasksApi:{create:async(w:string,task:ReturnType<typeof excerptTask>)=>{
      assert.equal(w,'w1');calls.push(task);
      if(calls.length===1)throw Error('offline');
    }},
  });
  await view.attach();
  assert.equal(view.error,'Offline');
  assert.equal(view.saved,false);
  assert.equal(view.excerpt,'Note\ntoken=private');
  await Promise.all([view.attach(),view.attach()]);
  assert.equal(view.saved,true);
  assert.equal(view.error,'');
  assert.equal(calls.length,2);
  for(const task of calls) {
    assert.equal(task.enabled,false);
    assert.equal(task.destination.type,'none');
    assert.doesNotMatch(task.prompt,/private/);
  }
});

test('a previously isolated slot is disconnected without flushing after mixed audio arrives',()=>{
  const uploads:string[]=[];
  const {RoomRecapCapture}=loadSource(new URL('../src/modules/rooms/recap-capture.ts',import.meta.url),{
    './recap-capture-policy.ts':capturePolicy,'./recap-client':{recapRequest:async(url:string)=>{uploads.push(url);}},
  }) as typeof import('../src/modules/rooms/recap-capture.ts');
  const room=fixture();
  const sources=new Map(room.members!.map(m=>[m.id,{memberId:m.id,generation:m.generation,
    stream:{getAudioTracks:()=>[{id:m.id}]} as unknown as MediaStream}]));
  let pauses=0,closed=0,flushes=0;
  const capture=new RoomRecapCapture(()=>sources,()=>new Map(),()=>{},()=>pauses++);
  try {
    capture.update(room,true);
    const slots=(capture as unknown as {audio:Map<string,unknown>}).audio;
    slots.set('m1',{source:sources.get('m1'),input:{disconnect(){}},processor:{disconnect(){},port:{close(){closed++},postMessage(){flushes++}}}});
    sources.get('m2')!.stream=sources.get('m1')!.stream;
    capture.update(room,true);
    assert.equal(slots.size,0);
    assert.equal(closed,1);
    assert.equal(flushes,0);
    assert.equal(pauses,1);
    assert.ok(uploads.some(url=>url.endsWith('/gap')));
    assert.ok(!uploads.some(url=>url.endsWith('/audio')));
  } finally {capture.dispose();}
});
