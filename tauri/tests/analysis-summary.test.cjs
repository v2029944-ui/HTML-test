const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

test('simultaneous totals share SQL for the same workspace, dates and organizations regardless of work selection', async () => {
 const window = {sharedWorkspace:{state:{workspace_token:'first'}}};
 vm.runInNewContext(fs.readFileSync(path.join(__dirname,'../analysis-summary.js'),'utf8'), {window,AbortController});
 const scope = {revision:3,source:'daily',displayType:'month',type:'day',from:'2024-02-01',to:'2024-02-29',
  baseFrom:'2024-01-01',baseTo:'2024-01-31',organizations:['A'],allNames:false,selectedNames:['Работа'],selectedKeys:['work:a']};
 let comparisons = 0, organizations = 0;
 const signals=[];
 const api = {
  nativeAnalysisCompare:async (...args) => {signals.push(args.at(-1));return ++comparisons;},
  nativeAnalysisOrganizations:async () => ++organizations
 };
 const read = (s) => window.analysisSummary.read(api,s);
 const first = read(scope);
 for (const patch of [{organizations:['A']},{allNames:true},{selectedNames:['Другая']},{selectedKeys:['group:a']},
  {excludedGroupKeys:['group:b']}]) {
  assert.equal(first,read({...scope,...patch}));
 }
 assert.deepEqual([comparisons,organizations],[1,1]);
 for (const patch of [{revision:4},{source:'imported'},{displayType:'week'},{type:'month'},{from:'2024-02-02'},
  {to:'2024-02-28'},{baseFrom:'2024-01-02'},{baseTo:'2024-01-30'},{organizations:['B']}]) {
  const normal = read(scope), changed = read({...scope,...patch});
  assert.notEqual(normal,changed);
  assert.equal(signals.at(-2).aborted,true);
  assert.equal(signals.at(-1).aborted,false);
 }
 const current = read(scope);
 window.sharedWorkspace.state.workspace_token = 'second';
 assert.notEqual(read(scope),current);
 await first;
 const failure = Error('ошибка чтения');
 api.nativeAnalysisCompare = async () => { throw failure; };
 await assert.rejects(read(scope),failure);
 api.nativeAnalysisCompare = async () => ++comparisons;
 await read(scope);
});

test('overview totals explicitly keep all works while the separate detail work selection changes',async()=>{
 const window={};vm.runInNewContext(fs.readFileSync(path.join(__dirname,'../analysis-summary.js'),'utf8'),{window,AbortController});
 const calls=[],api={nativeAnalysisCompare:async(...args)=>{calls.push(['compare',args]);return {};},nativeAnalysisOrganizations:async(...args)=>{calls.push(['organizations',args]);return [];}};
 const scope={revision:1,type:'day',source:'daily',displayType:'day',from:'2024-01-10',to:'2024-01-11',baseFrom:'2024-01-01',baseTo:'2024-01-02',organizations:['A','B','C','D'],allNames:false,selectedNames:['Группа'],selectedKeys:['group:g']};
 await window.analysisSummary.read(api,scope);
 assert.deepEqual(calls[0][1].slice(7,-1),[null,null,false]);assert.deepEqual(calls[1][1].slice(5,-1),[null,null]);
 const shell=window.analysisSummary.read(api,scope,true),detail=window.analysisSummary.read(api,scope);
 assert.equal(shell,detail);await shell;
 assert.equal(calls[2][1].at(-2),true);
 assert.deepEqual(scope.selectedNames,['Группа']);
});

test('a summary refresh cancels both reads when a second view requested leaders',async()=>{
 const window={};
 vm.runInNewContext(fs.readFileSync(path.join(__dirname,'../analysis-summary.js'),'utf8'),{window,AbortController});
 const pending=[];
 const api={nativeAnalysisCompare:(...args)=>new Promise(resolve=>pending.push({signal:args.at(-1),resolve})),
  nativeAnalysisOrganizations:async()=>[]};
 const scope={revision:1,organizations:['A']};
 const first=window.analysisSummary.read(api,scope);
 const leaders=window.analysisSummary.read(api,scope,true);
 assert.equal(pending[0].signal,pending[1].signal);
 pending[1].resolve({});await leaders;

 const refresh=window.analysisSummary.read(api,{...scope,revision:2});
 assert.equal(pending[0].signal.aborted,true);
 assert.equal(pending[2].signal.aborted,false);
 pending[0].resolve({});pending[2].resolve({});await Promise.all([first,refresh]);
});

test('selection displays unique work counts and keeps only the highest selected rows', () => {
 const window={};
 vm.runInNewContext(fs.readFileSync(path.join(__dirname,"../analysis-summary.js"),"utf8"),{window});
 const {topLevelWorkRows,workSelectionText}=window.analysisSummary;
 const rows=[
  {key:'group:r',kind:'group'},
  {key:'group:c',kind:'group',ancestor_keys:['group:r']},
  {key:'work:w',kind:'work',ancestor_keys:['group:r','group:c']},
  {key:'work:u',kind:'work'}
 ];
 assert.deepEqual(Array.from(topLevelWorkRows(rows),row=>row.key),['group:r','work:u']);
 assert.deepEqual(Array.from(topLevelWorkRows(rows.slice(1)),row=>row.key),['group:c','work:u']);
 assert.equal(workSelectionText({selected:5,total:10}),'Выбрано 5 из 10 работ');
});
