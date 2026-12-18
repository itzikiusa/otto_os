import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {runInNewContext} from 'node:vm';
import { safeJsonParse } from '../src/lib/safeJson.ts';
import ts from 'typescript';
function setup(extra:Record<string,unknown>={}) {
  const sockets: any[]=[];
  class Socket {onopen:any;onmessage:any;onclose:any;onerror:any;sent:string[]=[];closed=false;url:string;constructor(url:string){this.url=url;sockets.push(this);}send(s:string){this.sent.push(s);}close(){this.closed=true;}}
  const context:any={exports:{} as any,$state:Object.assign((v:any)=>v,{raw:(v:any)=>v}),URL,WebSocket:Socket,require:()=>({baseUrl:()=> 'http://localhost:7700',getToken:()=> 'token',safeJsonParse}),...extra};
  runInNewContext(ts.transpileModule(readFileSync(new URL('../src/lib/stores/apiStream.svelte.ts',import.meta.url),'utf8'),{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2022}}).outputText,context);
  return {v:context.exports.apiStream,sockets};
}
test('late callbacks from a replaced socket cannot mutate current stream',()=>{
  const {v,sockets}=setup();const req={url:'https://example.test',method:'GET',headers:[]};
  v.connect('A','sse',req);v.connect('B','sse',req);
  sockets[0].onclose();sockets[0].onerror();sockets[0].onmessage({data:JSON.stringify({type:'event',data:'stale'})});
  assert.equal(v.status,'connecting');assert.equal(v.items.length,0);
  sockets[1].onopen();assert.match(sockets[1].url,/workspace_id=B/);
  assert.equal(JSON.parse(sockets[1].sent[0]).request.url,req.url);
});
test('switching request tabs keeps background stream alive while isolating active tab console and send',()=>{
  const {v,sockets}=setup();
  v.connect('A','websocket',{url:'https://a.test',method:'GET',headers:[]},'tab-a');
  sockets[0].onopen();
  sockets[0].onmessage({data:JSON.stringify({type:'open',detail:'A'})});
  sockets[0].onmessage({data:JSON.stringify({type:'message',data:'only A'})});
  v.retainOwner('A','tab-b');
  // Active tab-b has its own empty console and cannot send to tab-a.
  assert.equal(v.active,false);
  assert.equal(v.items.length,0);
  const before=sockets[0].sent.length;
  v.send('must not reach A');
  assert.equal(sockets[0].sent.length,before);
  // Background tab-a stays connected and still buffers arriving messages.
  assert.equal(sockets[0].closed,false);
  assert.equal(v.isActiveTab('tab-a'),true);
  sockets[0].onmessage({data:JSON.stringify({type:'message',data:'while away'})});
  assert.equal(v.items.length,0);
  // Switching back to tab-a restores its live connection and full log.
  v.retainOwner('A','tab-a');
  assert.equal(v.active,true);
  assert.equal(v.items.length,3);
  assert.equal(v.items.at(-1).data,'while away');
});
test('closing a tab or switching workspaces tears down only the affected streams',()=>{
  const {v,sockets}=setup();
  const req={url:'https://a.test',method:'GET',headers:[]};
  v.connect('A','sse',req,'tab-1');
  sockets[0].onmessage({data:JSON.stringify({type:'open',detail:'1'})});
  v.connect('A','sse',req,'tab-2');
  sockets[1].onmessage({data:JSON.stringify({type:'open',detail:'2'})});
  // Closing tab-1 via reconcileTabs drops tab-1 and leaves tab-2 open.
  v.reconcileTabs('A',['tab-2'],'tab-2');
  assert.equal(sockets[0].closed,true);
  assert.equal(v.statusFor('tab-1'),'idle');
  assert.equal(sockets[1].closed,false);
  assert.equal(v.statusFor('tab-2'),'open');
  // Switching workspace tears down remaining streams from workspace A.
  v.retainOwner('B','tab-3');
  assert.equal(sockets[1].closed,true);
  assert.equal(v.openCount,0);
});
test('concurrent open streams are bounded to 4 and evict the oldest open stream',()=>{
  const {v,sockets}=setup();
  const req={url:'https://s.test',method:'GET',headers:[]};
  for (let i=1;i<=5;i++) {
    v.connect('A','sse',req,`tab-${i}`);
    sockets[i-1].onmessage({data:JSON.stringify({type:'open',detail:String(i)})});
  }
  assert.equal(v.openCount,4);
  assert.equal(sockets[0].closed,true);
  assert.equal(v.statusFor('tab-1'),'closed');
  assert.equal(v.statusFor('tab-2'),'open');
  assert.equal(v.statusFor('tab-5'),'open');
});
test('stream console retains a bounded tail and counts discarded messages',()=>{
 const {v,sockets}=setup();v.connect('A','sse',{url:'https://example.test',method:'GET',headers:[]});
 for(let n=0;n<2100;n++) sockets[0].onmessage({data:JSON.stringify({type:'event',data:String(n)})});
 assert.equal(v.items.length,1000);assert.equal(v.dropped,1100);assert.equal(v.items.at(-1).data,'2099');
});
test('a message burst updates the console once per animation frame',()=>{
 const frames:(()=>void)[]=[];
 const {v,sockets}=setup({requestAnimationFrame:(cb:()=>void)=>{frames.push(cb);return frames.length;}});
 v.connect('A','sse',{url:'https://example.test',method:'GET',headers:[]});
 const before=v.items;
 for(let n=0;n<1500;n++) sockets[0].onmessage({data:JSON.stringify({type:'event',data:String(n)})});
 assert.equal(v.items,before);assert.equal(frames.length,1);
 frames.shift()!();
 assert.equal(v.items.length,1000);assert.equal(v.dropped,500);assert.equal(v.items[0].data,'500');assert.equal(v.items.at(-1).data,'1499');
 v.clear();assert.equal(v.items.length,0);assert.equal(v.dropped,0);
});
test('retainOwner and reconcileTabs are idempotent without bumping rev when unchanged',()=>{
 const {v}=setup();
 v.reconcileTabs('A',['tab-1'],'tab-1');
 const revAfterFirst=(v as unknown as {rev:number}).rev;
 v.retainOwner('A','tab-1');
 v.reconcileTabs('A',['tab-1'],'tab-1');
 assert.equal((v as unknown as {rev:number}).rev,revAfterFirst);
});

test('background relay retry keeps the foreground console and outbound messages on its own tab',async () => {
  const {v,sockets}=setup({require:()=>({baseUrl:()=> 'http://localhost:7700',getToken:()=> 'token',confirmNewHost:async () => true,safeJsonParse})});
  const req={url:'wss://a.test',method:'GET',headers:[]};
  v.connect('A','websocket',req,'a');
  v.connect('A','websocket',{...req,url:'wss://b.test'},'b');
  sockets[1].onmessage({data:JSON.stringify({type:'open'})});
  sockets[0].onmessage({data:JSON.stringify({type:'error',message:"needs_confirm=new_host host 'a.test'"})});
  await new Promise(r => setImmediate(r));
  assert.equal(sockets.length,3);
  sockets[2].onmessage({data:JSON.stringify({type:'open'})});
  v.send('for B');
  assert.equal(v.tabId,'b');
  assert.equal(JSON.parse(sockets[1].sent.at(-1)).data,'for B');
});
