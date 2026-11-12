import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import test from 'node:test';
import {Window} from 'happy-dom';
const source=readFileSync(new URL('../crates/monocode-core/src/provider/claude_web_usage.js',import.meta.url),'utf8');
const org='00000000-0000-4000-8000-000000000001';
function fixture(url='https://claude.ai/chat/00000000-0000-4000-8000-000000000002') {
 const window=new Window({url});
 const calls=[];let responses=[];
 window.fetch=async(path,options)=>{
  calls.push({path,options});
  const response=responses.shift();assert.ok(response,'unexpected fetch '+path);
  if(response instanceof Error)throw response;
  return {ok:response.status===undefined||response.status===200,status:response.status??200,headers:{get:name=>name==='content-type'?(response.type??'application/json'):null},text:async()=>JSON.stringify(response.body)};
 };
 const run=window.eval(`(${source})`);
 return {window,calls,run,set:values=>responses=values};
}
async function result(f,nonce='test-1') {
 for(let i=0;i<30;i++){
  await new Promise(resolve=>setTimeout(resolve,0));
  const state=f.run('status',{nonce});
  if(!state.pending)return state;
 }
 throw Error('mock usage did not settle');
}
test('same-origin quota reads return only actual reported fields and preserve zero',async()=>{
 const f=fixture();
 f.set([{body:[{uuid:org,name:'Private org'}]},{body:{five_hour:{utilization:0,resets_at:'2026-12-01T00:00:00Z',secret:'omit'},seven_day:null,tokenAllowance:200000,cost:99,identity:'omit'}}]);
 assert.equal(f.run('start',{nonce:'test-1'}).pending,true);
 const value=await result(f);
 assert.equal(value.reported.five_hour.utilization,0);
 assert.equal(JSON.stringify(value).includes('omit'),false);
 assert.equal('tokenAllowance' in value.reported,false);assert.equal('cost' in value.reported,false);
 assert.deepEqual(f.calls.map(call=>call.path),['/api/organizations',`/api/organizations/${org}/usage`]);
 for(const {options}of f.calls){assert.equal(options.method,'GET');assert.equal(options.credentials,'same-origin');assert.equal(options.redirect,'error');}
 assert.equal(f.run('start',{nonce:'test-1'}).pending,false);assert.equal(f.calls.length,2,'same nonce never duplicates the refresh');
 f.window.happyDOM.abort();
});
test('ambiguous organizations never choose a billing scope',async()=>{
 const f=fixture();f.set([{body:[{uuid:org},{uuid:'00000000-0000-4000-8000-000000000003'}]}]);
 f.run('start',{nonce:'test-1'});await assert.rejects(result(f),/multiple organizations/);assert.equal(f.calls.length,1);f.window.happyDOM.abort();
});
test('sign-in, browser-check, error and size responses remain unavailable without response-body leaks',async()=>{
 for(const response of [{status:401,body:{secret:'private'}},{status:403,body:{secret:'private'}},{type:'text/html',body:'<html>sign in</html>'},{body:{payload:'a'.repeat(1024*1024+1)}}]){
  const f=fixture();f.set([response]);f.run('start',{nonce:'test-1'});
  await assert.rejects(result(f),error=>{assert.equal(String(error).includes('private'),false);return true;});
  assert.equal(f.calls.length,1);f.window.happyDOM.abort();
 }
});
test('wrong origin and login pages never initiate any fetch',()=>{
 for(const url of ['https://example.com','https://claude.ai.evil.example/new','http://claude.ai/new','https://claude.ai:1234/new','https://claude.ai/login']){
  const f=fixture(url);assert.throws(()=>f.run('start',{nonce:'test-1'}));assert.equal(f.calls.length,0);f.window.happyDOM.abort();
 }
});
test('a superseded completion cannot become another refresh result',async()=>{
 const f=fixture();f.set([{body:[{uuid:org}]},{body:[{uuid:org}]},{body:{five_hour:{utilization:12}}},{body:{five_hour:{utilization:24}}}]);
 f.run('start',{nonce:'old'});f.run('start',{nonce:'test-1'});
 await result(f);assert.throws(()=>f.run('status',{nonce:'old'}),/interrupted/);
 f.window.happyDOM.abort();
});

test('multiple organizations use only the website active organization preference',async()=>{
 const f=fixture();const other='00000000-0000-4000-8000-000000000003';
 f.window.document.cookie='lastActiveOrg='+other+'; path=/; Secure';
 f.set([{body:[{uuid:org},{uuid:other}]},{body:{five_hour:{utilization:17}}}]);
 f.run('start',{nonce:'test-1'});const value=await result(f);
 assert.equal(value.reported.five_hour.utilization,17);
 assert.equal(f.calls[1].path,`/api/organizations/${other}/usage`);
 assert.equal(JSON.stringify(value).includes(other),false);
 f.window.happyDOM.abort();
});
test('stale organization preference cannot select another organization',async()=>{
 const f=fixture();f.window.document.cookie='lastActiveOrg=00000000-0000-4000-8000-000000000009; path=/; Secure';
 f.set([{body:[{uuid:org},{uuid:'00000000-0000-4000-8000-000000000003'}]}]);
 f.run('start',{nonce:'test-1'});await assert.rejects(result(f),/multiple organizations/);
 assert.equal(f.calls.length,1);f.window.happyDOM.abort();
});
