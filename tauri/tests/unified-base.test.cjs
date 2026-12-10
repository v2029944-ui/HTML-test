'use strict';
const test=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path'),vm=require('node:vm');
function node(){return {dataset:{},children:[],hidden:false,append(...x){this.children.push(...x);},setAttribute(){},addEventListener(name,fn){this[name]=fn;}};}
function mount(){const status=node(),calls=[],listeners=[],state={reports:[],settings:{},selectedOrganizations:new Set()};let failure=null;const api={nativeSettingsBootstrap:async()=>{calls.push('bootstrap');return{revision:7,org_names:['А','Б','В','Г'],reports:21};},nativeAnalysisIndexPage:async(revision,kind,after,limit)=>{calls.push([kind,after,limit]);if(failure)throw failure;return kind==='day'&&!after?{processed:20,done:false,next:'cursor'}:{processed:kind==='day'?1:0,done:true,next:null};},nativeAnalysisIndexSettings:async()=>calls.push('settings')};const csv=()=>{};const window={desktopAPI:api,unifiedOriginal:{state,$:()=>null,el:()=>node(),notice(){},tableCsvButton:csv},nativePeriodSelection:{range(){}}};const context={window,document:{querySelector:()=>status},tableCsvButton:csv};vm.runInNewContext(fs.readFileSync(path.join(__dirname,'../unified-base.js'),'utf8'),context);window.unifiedUI.onSnapshot(value=>listeners.push(value?.revision??null));return{window,UI:window.unifiedUI,calls,listeners,status,fail:error=>failure=error};}
test('startup indexes bounded chunks then publishes revision without whole-history capabilities',async()=>{const m=mount();await m.UI.refresh();assert.deepEqual(JSON.parse(JSON.stringify(m.calls)),['bootstrap',['day',null,20],['day','cursor',20],['week',null,20],['month',null,20],'settings']);assert.deepEqual(m.listeners,[null,7]);assert.ok(Object.isFrozen(m.UI.state.reports));assert.equal(m.UI.state.reports.length,0);});
test('failed refresh invalidates previously published queries and rejects without stale revision',async()=>{const m=mount();await m.UI.refresh();m.fail(Error('SQL locked'));await assert.rejects(m.UI.refresh(),/SQL locked/);assert.equal(m.UI.revision,null);assert.equal(m.UI.snapshot,null);assert.deepEqual(m.listeners,[null,7,null,null]);assert.equal(m.UI.isCurrent(7),false);assert.throws(()=>m.UI.request({revision:7}),/изменились/);});
test('cancel stops before next chunk and leaves retry available',async()=>{const m=mount();m.UI.api.nativeAnalysisIndexPage;const request=m.UI.refresh();m.status.children[0].children[1].click();await assert.rejects(request,/остановлена/);assert.equal(m.UI.revision,null);assert.equal(m.status.children[0].children[2].hidden,false);});

test('a subscriber that fails before SQLite opens leaves the refresh retryable',async()=>{
 const m=mount(),error=Error('snapshot reset failed'),updates=[];
 const unsubscribe=m.UI.onSnapshot(async()=>{throw error;});
 m.UI.onSnapshot(value=>updates.push(value?.revision??null));
 const [label,cancel,retry]=m.status.children[0].children;
 await assert.rejects(m.UI.refresh(),failure=>failure===error);
 assert.deepEqual(m.calls,[]);
 assert.deepEqual(updates,[null]);
 assert.match(label.textContent,/Данные недоступны.*snapshot reset failed/);
 assert.equal(cancel.hidden,true);
 assert.equal(retry.hidden,false);
 unsubscribe();
 await m.UI.refresh();
 assert.equal(m.UI.revision,7);
 assert.deepEqual(updates,[null,null,7]);
});

test('failure during cleanup leaves the original SQL error visible and allows another refresh',async()=>{
 const m=mount(),error=Error('SQL locked'),updates=[];
 let initialReset=true;
 const unsubscribe=m.UI.onSnapshot(value=>{
  if(value!==null)return;
  if(initialReset){initialReset=false;return;}
  throw Error('subscriber cleanup failed');
 });
 m.UI.onSnapshot(value=>updates.push(value?.revision??null));
 const [label,cancel,retry]=m.status.children[0].children;
 m.fail(error);
 await assert.rejects(m.UI.refresh(),failure=>failure===error);
 assert.equal(m.UI.revision,null);
 assert.deepEqual(updates,[null,null]);
 assert.match(label.textContent,/Данные недоступны.*SQL locked/);
 assert.equal(cancel.hidden,true);
 assert.equal(retry.hidden,false);
 unsubscribe();
 m.fail(null);
 await m.UI.refreshWorkspace();
 assert.equal(m.UI.revision,7);
});

test('startup timings separate bootstrap and indexing and remain stable on refresh',async()=>{
 const m=mount(),entries=[];
 let time=0;
 m.window.performance={
  now:()=>time+=10,
  getEntriesByName:name=>entries.filter(entry=>entry.name===name),
  measure:(name,{start,end})=>entries.push({name,start,end})
 };
 await m.UI.refresh();
 await m.UI.refresh();
 assert.deepEqual(entries,[
  {name:'analiz-startup-bootstrap',start:10,end:20},
  {name:'analiz-startup-indexing',start:20,end:undefined}
 ]);
});

test('autoimport refresh waits for at least the committed revision',async()=>{
 const m=mount();
 const commit={revision:7},orig=m.UI.api.nativeSettingsBootstrap;
 m.UI.api.nativeSettingsBootstrap=async()=>({...await orig(),revision:commit.revision});
 let indexed,finish;
 const indexing=new Promise(resolve=>{indexed=resolve;});
 const pending=new Promise(resolve=>{finish=resolve;});
 m.UI.api.nativeAnalysisIndexSettings=async rev=>{if(rev===7){indexed();await pending;}};
 const manual=m.UI.refresh();
 await indexing;
 commit.revision=8;
 const afterImport=m.window.nativeWorkspaceRefresh(8);
 finish();
 assert.equal((await manual).revision,7);
 assert.equal(await afterImport,true);
 assert.equal(m.UI.snapshot.revision,8);
 assert.deepEqual(m.listeners,[null,7,null,8]);
});
