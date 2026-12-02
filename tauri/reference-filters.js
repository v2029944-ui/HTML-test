/* One filter scope for the two reference screens and the native SQL detail tabs. */
(function(){
'use strict';
const C=window.referenceCalendar,UI=window.unifiedUI;
const kinds=['day','week','month','year'];
const baselines=[['prev','Предыдущий равный период'],['prevWeek','Прошлая неделя'],['prevMonth','Прошлый месяц'],['year','Тот же период год назад'],['custom','Свой период…']];
const plural=new Intl.PluralRules('ru');
const panel=document.getElementById('reportShell');
const one=selector=>panel.querySelector(selector),many=selector=>[...panel.querySelectorAll(selector)];
const make=(tag,text)=>{const el=document.createElement(tag);if(text!==undefined)el.textContent=text;return el;};
const button=(text,fn)=>{const el=make('button',text);el.type='button';el.onclick=fn;return el;};
const size=(lo,hi)=>1+Math.round((Date.parse(hi)-Date.parse(lo))/86400000);
const interval=(lo,hi)=>lo===hi?C.stamp(lo):(lo.slice(0,4)===hi.slice(0,4)?C.stamp(lo).slice(0,5):C.stamp(lo))+' — '+C.stamp(hi);
const longDate=new Intl.DateTimeFormat('ru',{day:'numeric',month:'long',year:'numeric',timeZone:'UTC'});
const shortDate=new Intl.DateTimeFormat('ru',{day:'numeric',month:'long',timeZone:'UTC'});
function rangeCaption(lo,hi,includeYear=true){
 const format=includeYear?longDate:shortDate;
 return format.formatRange(C.dateOf(lo),C.dateOf(hi)).replace(/\s*г\.$/,'');
}
const duration=(lo,hi)=>{const n=size(lo,hi);return n+' '+({one:'день',few:'дня',many:'дней',other:'дня'}[plural.select(n)])+' · дата «По» включительно';};
const today=()=>{const d=new Date();return C.dateAt(d.getFullYear(),d.getMonth(),d.getDate());};
let initialized=false,scope=null,revision=null,snapshot=null,latestDay=null,lastTicket=0,latestType=null,userDates=false,syncFields=null;
let refreshOpenWorkPicker=null;
let workspaceKey=null;
let orgs=new Set(),orgNames=[],allOrgs=true,allNames=true,nameRows=new Map(),nameCount=0,metric='amount',workCounts=null;
let workCountTicket=0,workCountNotice='';
let kind='week',source='daily',mode='range',rule='prev',custom=null,customEnd=null,from,to;
let importedWeekday=1,boundsPending=false,boundsFailed=false,nameMetadata=null;
const detailPanels=['chartPanel','structurePanel','comparison','usualPanel','regularityPanel','overviewPanel','changes'];
function previousYear(value){
 const d=C.dateOf(value),y=d.getUTCFullYear()-1,m=d.getUTCMonth();
 return C.dateAt(y,m,Math.min(d.getUTCDate(),C.dateOf(C.dateAt(y,m+1,0)).getUTCDate()));
}
function filterPeriod(value,unit=kind){return C.period(value,unit,source==='imported'?importedWeekday:1);}
function importedBound(value){return filterPeriod(value)[0];}
function baseRange(){
 const n=size(from,to);
 if(rule==='custom'&&custom&&customEnd)return [custom,customEnd];
 if(rule==='year'){
  const end=previousYear(to);
  return [previousYear(from),kind==='month'?C.period(end,'month')[1]:end];
 }
 if(rule==='prevWeek'||rule==='prevMonth'){
  const unit=rule==='prevWeek'?'week':'month';
  return filterPeriod(C.day(filterPeriod(from,unit)[0],-1),unit);
 }
 if(source==='imported'&&kind==='month'){
  const idx=date=>Number(date.slice(0,4))*12+Number(date.slice(5,7));
  const span=idx(to)-idx(from)+1,d=C.dateOf(rule==='custom'?custom:from);
  const start=C.dateAt(d.getUTCFullYear(),d.getUTCMonth()-(rule==='custom'?0:span));
  const f=C.dateOf(start);
  return [start,C.dateAt(f.getUTCFullYear(),f.getUTCMonth()+span,0)];
 }
 const lo=rule==='custom'?custom:C.day(from,-n);
 return [lo,C.day(lo,n-1)];
}
function allowRule(value){
 if(source==='daily'||kind==='day')return true;
 if(value==='prevWeek')return kind==='week';
 if(value==='prevMonth')return kind==='month';
 if(value==='year')return kind!=='week';
 return true;
}
function dates(start,end=start){
 const lo=filterPeriod(start)[0],hi=filterPeriod(mode==='single'?start:end)[1];
 if(!C.valid(lo)||!C.valid(hi)||lo>hi)return false;
 from=lo;to=hi;return true;
}
function shift(direction){
 if(!snapshot||boundsPending||boundsFailed)return;
 let lo,hi;
 if(kind==='month'||kind==='year'){
  const a=C.dateOf(from),b=C.dateOf(to);
  const delta=direction*((b.getUTCFullYear()-a.getUTCFullYear())*12+b.getUTCMonth()-a.getUTCMonth()+1);
  lo=C.dateAt(a.getUTCFullYear(),a.getUTCMonth()+delta);hi=C.dateAt(b.getUTCFullYear(),b.getUTCMonth()+delta);
 }else{const delta=direction*size(from,to);lo=C.day(from,delta);hi=C.day(to,delta);}
 if(C.valid(lo)&&C.valid(hi)&&dates(lo,hi)){userDates=true;stage();}
}
function chooseDate(target,anchor){
 if(!snapshot||boundsPending||boundsFailed)return;
 const opened=snapshot,openedDraft=draftStart,openedKind=kind,openedSource=source,weekly=source==='imported'&&kind==='week';
 const weeksForDay=weekly?C.savedWeeksForDay(UI.api,opened.revision,()=>snapshot===opened&&source===openedSource&&kind===openedKind):undefined;
 const current=target==='base'?baseRange()[0]:target==='baseEnd'?baseRange()[1]:target==='end'?to:from;
 C.open({anchor,title:target==='base'?'Начало базового периода':target==='baseEnd'?'Конец базового периода':mode==='single'?'Период':target==='start'?'Начало диапазона':'Конец диапазона',unit:kind,initial:current,spanFor:(target==='base'||target==='baseEnd')&&weekly?(v,k)=>C.period(v,k,C.dateOf(baseRange()[0]).getUTCDay()):filterPeriod,weeksForDay,apply(value,unit,weekStart){
  if(snapshot!==opened||draftStart!==openedDraft||kind!==openedKind||source!==openedSource||boundsPending||boundsFailed){UI.notice('Периоды изменились. Откройте календарь повторно.',true);return;}
  if(weekly){
   if(target==='base'){rule='custom';custom=weekStart||C.period(value,'week',C.dateOf(current).getUTCDay())[0];customEnd=null;stage();return;}
   if(target==='baseEnd'){
    const first=baseRange()[0],lastWeek=weekStart||C.period(value,'week',C.dateOf(first).getUTCDay())[0];
    if(lastWeek<first||C.dateOf(lastWeek).getUTCDay()!==C.dateOf(first).getUTCDay()){
     UI.notice('Конечная неделя должна начинаться в тот же день недели и не раньше начальной.',true);return;
    }
    rule='custom';custom=first;customEnd=C.day(lastWeek,6);stage();return;
   }
   if(weekStart){
    const weekday=C.dateOf(weekStart).getUTCDay();
    if(mode==='range'&&weekday!==importedWeekday&&(target==='end'?weekStart>from:C.day(weekStart,6)<to))
     UI.notice('Открыта неделя с другим днём начала. Для диапазона выберите вторую неделю с тем же днём начала.');
    if(weekday!==importedWeekday){from=weekStart;to=C.day(weekStart,6);}
    importedWeekday=weekday;value=weekStart;
   }
  }
  if(target==='base'){rule='custom';custom=filterPeriod(value)[0];customEnd=null;}
  else if(target==='baseEnd'){
   const start=baseRange()[0],end=filterPeriod(value)[1];
   if(end<start){UI.notice('Конец базы не может быть раньше начала.',true);return;}
   rule='custom';custom=start;customEnd=end;
  }else {userDates=true;if(target==='end')dates(value<from?value:from,value);else dates(value,value>to?value:to);}
  stage();
 }});
}
function paint(lo,hi){
 const range=mode==='range',caption=interval(from,to);
 one('[data-period-selection]').value=kind+':'+mode;
 one('.report-dates').classList.toggle('single-date',!range);
 for(const key of ['[data-start-label]','[data-base-start-label]'])one(key).textContent=range?'С':'Период';
 for(const key of ['[data-end-field]','[data-base-end-field]','[data-base-duration]','.period-duration'])one(key).hidden=!range;
 const current=one('[data-date=start]'),end=one('[data-date=end]');
 current.textContent=range?C.stamp(from):caption;
 end.textContent=C.stamp(to);current.setAttribute('aria-label',(range?'Начало диапазона':'Выбрать период')+', '+current.textContent);end.setAttribute('aria-label','Конец диапазона, '+end.textContent);
 one('.period-duration').textContent=range?duration(from,to):'';
 const baseStart=one('[data-base-start]'),baseEnd=one('[data-base-end]');
 baseStart.textContent=range?C.stamp(lo):interval(lo,hi);baseEnd.textContent=C.stamp(hi);
 baseStart.setAttribute('aria-label','Начало базового периода: '+C.stamp(lo)+'. Выбрать другую дату');
 baseEnd.setAttribute('aria-label','Конец базового периода: '+C.stamp(hi)+'. Выбрать другую дату');
 one('[data-base-duration]').textContent=range?duration(lo,hi):'';
 const months=(Number(to.slice(0,4))-Number(from.slice(0,4)))*12+Number(to.slice(5,7))-Number(from.slice(5,7))+1;
 const units={day:[size(from,to),'дн.'],week:[size(from,to)/7,'нед.'],month:[months,'мес.'],year:[months/12,'г.']};
 const days=size(from,to);
 const offset=kind==='month'||kind==='year'?units[kind].join(' '):days+' '+({one:'день',few:'дня',many:'дней',other:'дня'}[plural.select(days)]);
 one('[data-shift-caption]').textContent='Сдвиг на '+offset;
 one('.filter-shift-note').textContent=rule==='custom'?'Начало периода сравнения задано вручную.':'Сравнение сдвигается автоматически вместе с выбранным периодом.';
 for(const arrow of many('[data-shift]')){
  arrow.title='Сдвинуть '+(arrow.dataset.shift==='1'?'вперёд':'назад')+' на '+units[kind].join(' ');
  arrow.setAttribute('aria-label',arrow.title);
 }
 one('[data-compare]').value=rule;
 for(const opt of one('[data-compare]').options)opt.disabled=!allowRule(opt.value);
 one('[data-measure]').value=metric;one('#referenceSource').value=source;one('#referenceSource option[value=imported]').disabled=kind==='year';
 one('[data-pick=orgs]').textContent=orgs.size===1?[...orgs][0]:allOrgs&&orgs.size?'Все ('+orgs.size+')':'Выбрано '+orgs.size+' из '+orgNames.length;
 const workFilter=one('[data-pick=works]');
 const stagedWorks=draftStart&&nameRows!==draftStart.nameRows;
 workFilter.textContent=stagedWorks?(allNames?'Все работы и группы':'Выбрано позиций: '+nameRows.size):workCountNotice||(workCounts
  ? window.analysisSummary.workSelectionText({selected:allNames?workCounts.total:workCounts.selected,total:workCounts.total})
  : allNames?'Все работы и группы':'Выбрано '+nameRows.size+' из '+nameCount);
 const currentCaption=rangeCaption(from,to);
 one('.filter-current-period').textContent='Период: '+currentCaption;
 const sameYear=lo.slice(0,4)===hi.slice(0,4)&&lo.slice(0,4)===from.slice(0,4)&&lo.slice(0,4)===to.slice(0,4);
 const summary=[allOrgs?'Все подразделения':'Подразделений '+orgs.size+' из '+orgNames.length];
 if(allNames)summary.push('Все работы');
 if(source!=='daily')summary.push({day:'Дневные отчёты',week:'Недельные отчёты',month:'Месячные отчёты'}[kind]);
 if(metric==='count')summary.push('количество');
 if(!allNames)summary.push('в аналитике: '+(nameRows.size===1?window.analysisSummary.workLabel([...nameRows.values()][0].name):'выбрано позиций '+nameRows.size));
 one('.filter-summary').textContent='Сравнение: '+rangeCaption(lo,hi,!sameYear)+'\u00a0·\u00a0'+summary.join(', ');
 const note=one('.period-length-note');note.hidden=size(lo,hi)===size(from,to);note.textContent=note.hidden?'':'Интервалы разной длительности. Сравниваются итоги за каждый интервал.';
}
let appliedDetailScope;
function syncDetails(){
 if(boundsPending)return;
 const current=scope?.revision===UI.revision?scope:null;
 // Revisiting a tool keeps its local choices until a shared filter actually changes.
 if(current===appliedDetailScope)return;
 appliedDetailScope=current;
 return window.unifiedAnalytics.applyReferenceScope(current);
}
let draftStart=null,draftReset=false;
function filterState(){
 return {kind,source,mode,rule,custom,customEnd,from,to,userDates,importedWeekday,metric,orgs,allOrgs,allNames,nameRows};
}
function stage(){
 if(!draftStart)return publish();
 const [lo,hi]=baseRange(),apply=one('[data-apply-filters]');
 if(![from,to,lo,hi].every(C.valid)||lo>hi){
  apply.disabled=true;
  UI.notice('Период за пределами поддерживаемого календаря.',true);
  return;
 }
 paint(lo,hi);
 const current=filterState();
 apply.disabled=boundsPending||!snapshot||boundsFailed&&source===draftStart.source||
  !draftReset&&Object.keys(draftStart).every(key=>draftStart[key]===current[key]);
 const status=one('[data-filter-draft-status]');
 status.hidden=apply.disabled;
 status.textContent=apply.disabled?'':'Изменения не применены'+(orgs!==draftStart.orgs&&orgs.size&&orgs.size<=3?' · '+[...orgs].join(', '):'');
}
function discardDraft(){
 if(!draftStart)return;
 ({kind,source,mode,rule,custom,customEnd,from,to,userDates,importedWeekday,metric,orgs,allOrgs,allNames,nameRows}=draftStart);
 draftStart=null;draftReset=false;
 one('[data-apply-filters]').disabled=true;
 one('[data-filter-draft-status]').hidden=true;
}
function applyDraft(){
 if(!draftStart||one('[data-apply-filters]').disabled)return;
 const reload=source!==draftStart.source||source==='imported'&&kind!==draftStart.kind;
 if(draftReset)window.referenceResults.resetSelection?.();
 const worksChanged=nameRows!==draftStart.nameRows;
 draftStart=null;draftReset=false;
 one('[data-filter-draft-status]').hidden=true;
 if(!reload&&worksChanged)refreshWorkCount();
 one('[data-apply-filters]').disabled=true;
 if(!atSide())closeFilters(true);
 return reload&&snapshot?readBounds(snapshot):publish();
}
function publish(appliedInOverview=false){
 if(boundsPending)return;
 if(boundsFailed&&snapshot)return readBounds(snapshot);
 const [baseFrom,baseTo]=baseRange();
 if(![from,to,baseFrom,baseTo].every(C.valid)||baseFrom>baseTo){
  UI.notice('Период за пределами поддерживаемого календаря.',true);scope=null;window.referenceResults.refresh(null);return;
 }
 paint(baseFrom,baseTo);
 scope=revision===null?null:{revision,type:source==='daily'?'day':kind,displayType:kind,source,overviewMode:mode,
  from,to:source==='daily'?to:importedBound(to),baseFrom:source==='daily'||kind==='week'?baseFrom:importedBound(baseFrom),baseTo:source==='daily'?baseTo:kind==='week'?C.day(baseTo,-6):importedBound(baseTo),
  displayFrom:from,displayTo:to,displayBaseFrom:baseFrom,displayBaseTo:baseTo,organizations:[...orgs],metric,
  allNames,nameRows:[...nameRows.values()],selectedNames:allNames?[]:[...nameRows.values()].map(row=>row.name),selectedKeys:allNames?[]:[...nameRows.keys()]};
 if(one('.filter-fold').open)draftStart=filterState();
 const result=window.referenceResults.refresh(scope);
 // The overview can publish its own work selection without replaying every shared control.
 if(appliedInOverview===true&&window.referenceDetail?.active==='overviewPanel')appliedDetailScope=scope;
 else if(detailPanels.includes(window.referenceDetail?.active))void syncDetails();
 return result;
}
function setMetric(value){if(value!=='amount'&&value!=='count')return;metric=value;return publish();}
function openImportedPeriod(range){
 if(!range||!['day','week','month'].includes(range.kind)||!C.valid(range.from)||!C.valid(range.to)||range.from>range.to)return false;
 discardDraft();
 kind=range.kind;source=kind==='day'?'daily':'imported';mode='range';rule='prev';custom=null;userDates=true;
 from=range.from;to=range.to;
 if(kind==='week'){
  const lastStart=C.day(to,-6);
  // Mixed weekday schedules cannot be described by one weekly SQL sequence.
  if(range.mixedWeekStarts||C.dateOf(from).getUTCDay()!==C.dateOf(lastStart).getUTCDay()){
   from=lastStart;
   UI.notice('Загружены недели с разными днями начала. Открыта последняя загруженная неделя.');
  }
  importedWeekday=C.dateOf(from).getUTCDay();
 }
 return boundsPending&&snapshot?readBounds(snapshot):publish();
}
function refreshWorkCount(){
 const mine=++workCountTicket,opened=snapshot,selection=nameRows;
 workCountNotice='';
 if(!workCounts||allNames||!nameRows.size){
  if(workCounts)workCounts={...workCounts,selected:allNames?workCounts.total:0};
  return;
 }
 const label=one('[data-pick=works]'),keys=[...nameRows.keys()];
 label.textContent=workCountNotice='Подсчёт работ…';
 Promise.resolve().then(()=>UI.api.unifiedSelectedNameOptions(opened.revision,keys)).then(page=>{
  if(mine!==workCountTicket||opened!==snapshot)return;
  if(!page.work_counts)throw Error('Не удалось подсчитать работы');
  workCounts=page.work_counts;
  workCountNotice='';
  if(nameRows===selection)label.textContent=window.analysisSummary.workSelectionText(workCounts);
 }).catch(()=>{
  if(mine!==workCountTicket||opened!==snapshot)return;
  workCountNotice='Не удалось подсчитать работы';
  if(nameRows===selection)label.textContent=workCountNotice;
 });
}
function setWorks(everything,selection,appliedInOverview=false,fromDialog=false){
 if(!fromDialog)discardDraft();
 allNames=everything;nameRows=new Map(selection);
 if(fromDialog&&draftStart)return stage();
 refreshWorkCount();
 return publish(appliedInOverview);
}
function setOrganizations(values,fromDialog=false){
 if(!fromDialog)discardDraft();
 orgs=new Set(values.filter(x=>orgNames.includes(x)));allOrgs=orgs.size===orgNames.length;
 return fromDialog?stage():publish();
}
function close(box){box.closest('dialog')?.close();}
function listShell(title,anchor,described){
 const content=window.referenceDesktop.dialog(title,anchor);
 const box=make('div');box.className='filter-list-dialog';content.append(box);
 if(described)box.append(make('p',described));
 const query=make('input');query.type='search';query.setAttribute('aria-label','Найти в списке');
 const actions=make('div'),list=make('div'),count=make('output'),pages=make('div');
 actions.className='filter-list-actions';list.className='filter-checkboxes';pages.className='filter-list-actions';
 const label=make('label',title==='Подразделения'?'Поиск':'Поиск по названиям');
 label.className='filter-search-label';query.id='referenceFilterQuery';label.htmlFor=query.id;
 box.append(count,label,query,actions,list,pages);return {box,query,actions,list,count,pages};
}
function checkbox(list,text,checked,change,textClass){
 const label=make('label'),input=make('input');input.type='checkbox';input.checked=checked;
 const caption=make('span',text);if(textClass)caption.className=textClass;
 input.onchange=()=>change(input);label.append(input,caption);list.append(label);return input;
}
function chooseOrgs(anchor){
 const {box,query,actions,list,count}=listShell('Подразделения',anchor);
 const opened=snapshot,selected=new Set(orgs);
 query.placeholder='Введите название подразделения';
 const visible=()=>orgNames.filter(o=>o.toLocaleLowerCase('ru').includes(query.value.trim().toLocaleLowerCase('ru')));
 const all=button('Выбрать все',()=>{visible().forEach(x=>selected.add(x));draw();});
 const none=button('Снять выбор',()=>{visible().forEach(x=>selected.delete(x));draw();});
 const update=()=>count.textContent='Выбрано '+selected.size+' из '+orgNames.length;
 actions.append(all,none);
 function draw(){
  const items=visible();list.replaceChildren();for(const name of items)checkbox(list,name,selected.has(name),input=>{if(input.checked)selected.add(name);else selected.delete(name);update();});
  if(!items.length)list.append(make('p',orgNames.length?'Совпадений нет.':'Список пуст.'));
  all.textContent=query.value.trim()?'Выбрать найденные':'Выбрать все';all.disabled=none.disabled=!items.length;update();
 }
 query.oninput=draw;const apply=button('Применить',()=>{if(!opened||opened!==snapshot){UI.notice('Данные изменились. Откройте выбор повторно.',true);close(box);return;}close(box);setOrganizations([...selected],true);});window.referenceDesktop.setDialogApply(apply);draw();if(!query.hidden)query.focus();
}
function chooseWorks(anchor){
 const {box,query,actions,list,count,pages}=listShell('Работы и группы',anchor,'Для подробной аналитики. В сводке учитываются все работы.');
 query.placeholder='Найти работу';query.setAttribute('aria-label',query.placeholder);list.dataset.sqlScrollHost='reference-work-options';
 const opened=snapshot,selected=new Map(nameRows);
 let everything=allNames,rows=[],index=0,ticket=0,matchingTotal=0,hasUnselectable=false,changingAll=false,keepGroupsAction=null;
 const limit=50,entries=new WeakMap(),omission=make('p'),selectionProblem=make('p');
 const groupActions=make('div'),keepGroups=button('Оставить остальные доступные группы',()=>keepGroupsAction?.());
 groupActions.className='filter-list-actions';
 groupActions.hidden=true;
 groupActions.append(keepGroups);
 selectionProblem.setAttribute('role','status');
 selectionProblem.hidden=true;
 box.append(selectionProblem,groupActions);
 function clearSelectionProblem(){
  selectionProblem.hidden=groupActions.hidden=true;
  keepGroupsAction=null;
 }
 let branchId=0,searchTimer=null;
 const dialog=box.closest('dialog');
 const open=()=>box.isConnected&&dialog?.open!==false;
 const current=()=>open()&&opened===snapshot;
 function cancelSearch(){
  ++ticket;
  if(searchTimer!==null){clearTimeout(searchTimer);searchTimer=null;}
 }
 dialog?.addEventListener?.('close',()=>{
  cancelSearch();
  if(refreshOpenWorkPicker===onSnapshotChange)refreshOpenWorkPicker=null;
 },{once:true});
 let countTicket=0;
 const update=(resolvedCounts)=>{
  const mine=++countTicket;
  if(changingAll){count.textContent='Обновление выбора…';return;}
  if(!workCounts){count.textContent=everything?'Выбраны все работы и группы':'Выбрано '+selected.size+' из '+nameCount;return;}
  const format=window.analysisSummary.workSelectionText;
  if(everything||!selected.size){count.textContent=format({selected:everything?workCounts.total:0,total:workCounts.total});return;}
  if(resolvedCounts){count.textContent=format(resolvedCounts);return;}
  count.textContent='Подсчёт работ…';
  UI.api.unifiedSelectedNameOptions(opened.revision,[...selected.keys()]).then(page=>{
   if(mine===countTicket&&box.isConnected&&opened===snapshot)count.textContent=format(page.work_counts);
  }).catch(()=>{if(mine===countTicket&&box.isConnected&&opened===snapshot)count.textContent='Не удалось подсчитать работы';});
 };
 const all=button('Выбрать все',()=>{
  clearSelectionProblem();
  if(!query.value.trim()){everything=true;selected.clear();}
  else if(!everything){const added=new Map(selected);for(const row of rows)added.set(row.key,row);if(added.size>limit){UI.notice('Можно выбрать до 50 отдельных работ или все работы.',true);return;}for(const row of rows)selected.set(row.key,row);}
  updateSelection();
 });
 const clear=button('Снять выбор',()=>{
  clearSelectionProblem();
  if(query.value.trim()&&!everything){for(const row of rows)selected.delete(row.key);}else{everything=false;selected.clear();}
  updateSelection();
 });
 actions.append(all,clear);
 const apply=button('Применить',()=>{if(changingAll)return;if(!opened||opened!==snapshot){UI.notice('Данные изменились. Откройте выбор повторно.',true);close(box);return;}close(box);setWorks(everything,selected,false,true);});window.referenceDesktop.setDialogApply(apply);
 function statusLine(text){
  const message=make('p',text);
  message.setAttribute('role','status');
  return message;
 }
 function showStatus(text,action){
  window.sqlRowScroll.reset(list);
  list.replaceChildren(statusLine(text));
  if(action)list.append(action);
 }
 function showLoading(keepPage=false){
  all.disabled=clear.disabled=apply.disabled=true;
  if(keepPage)list.append(statusLine('Загрузка списка…'));
  else showStatus('Загрузка списка…');
 }
 function onSnapshotChange(){
  if(!open()||opened===snapshot)return;
  cancelSearch();
  clearSelectionProblem();
  all.disabled=clear.disabled=apply.disabled=query.disabled=true;
  const reopen=button('Открыть список заново',()=>chooseWorks(anchor));
  reopen.disabled=!snapshot||boundsPending||boundsFailed;
  showStatus('Данные изменились. Откройте список заново.',reopen);
 }
 refreshOpenWorkPicker=onSnapshotChange;
 function updateSelection(resolvedCounts){
  const search=Boolean(query.value.trim());
  const explicitOnly=search||nameCount>limit||matchingTotal<nameCount||hasUnselectable||Boolean(workCounts);
  all.disabled=changingAll||search&&!rows.length;
  query.disabled=clear.disabled=apply.disabled=changingAll;
  for(const input of list.querySelectorAll('input[type=checkbox]')){
   const row=entries.get(input);
   const inherited=row.ancestor_keys?.some(key=>selected.has(key));
   input.checked=everything||inherited||selected.has(row.key);
   input.disabled=changingAll||Boolean(inherited||(everything&&explicitOnly&&row.kind!=='group'));
   if(inherited)input.setAttribute('aria-description','Входит в выбранную группу');
   else input.removeAttribute('aria-description');
  }
  clear.textContent=search&&!everything?'Снять выбор с показанных':'Снять выбор';
  if(hasUnselectable)omission.textContent=everything
   ?'В общий итог входят также работы и группы с совпадающими или слишком длинными названиями.'
   :'Для индивидуального выбора доступны только работы и группы с уникальными названиями допустимой длины.';
  update(resolvedCounts);
 }
 async function deselectFromAll(row,input,groupsOnly=false){
  if(!current()||changingAll)return;
  const restoreFocus=document.activeElement===input||document.activeElement===keepGroups;
  clearSelectionProblem();
  changingAll=true;
  updateSelection();
  const ancestors=new Set(row.ancestor_keys);
  const remaining=[];
  let found=false,counts;
  async function collect(read){
   const first=await read(0);
   if(!current())return false;
   if(first.total_rows>limit-remaining.length+1)return false;
   const batch=[...first.rows];
   if(first.total_rows>limit){
    const last=await read(1);
    if(!current())return false;
    batch.push(...last.rows);
   }
   for(const entry of batch){
    if(entry.key===row.key)found=true;
    else if(ancestors.has(entry.key)){
     // Keep the siblings of the excluded subgroup, including any direct works.
     if(!await collect(page=>UI.api.unifiedGroupChildrenAtPage(opened.revision,entry.key,page)))return false;
    }else{
     if(remaining.length===limit)return false;
     remaining.push(entry.key);
    }
   }
   return true;
  }
  function showProblem(text){
   selectionProblem.textContent=text;
   selectionProblem.hidden=false;
  }
  try{
   const complete=await collect(groupsOnly
    ?page=>UI.api.unifiedWorkPickerAtPage(opened.revision,'',page)
    :page=>UI.api.unifiedNameOptionsAtPage(opened.revision,'',page,limit,true));
   if(!current())return;
   if(!complete){
    if(groupsOnly)showProblem('Осталось больше 50 позиций. Нажмите «Снять выбор» и отметьте нужные позиции.');
    else{
     showProblem('Осталось больше 50 позиций. Можно оставить остальные доступные группы, исключив работы без группы.');
     keepGroupsAction=()=>deselectFromAll(row,input,true);
     groupActions.hidden=false;
    }
    return;
   }
   const resolved=remaining.length?await UI.api.unifiedSelectedNameOptions(opened.revision,remaining):{rows:[]};
   if(!current())return;
   if(!found||resolved.rows.length!==remaining.length){
    showProblem('Нельзя сохранить остальные позиции для индивидуального выбора. Нажмите «Снять выбор» и отметьте нужные позиции.');
    return;
   }
   everything=false;
   for(const entry of resolved.rows)selected.set(entry.key,entry);
   counts=resolved.work_counts;
  }catch(error){
   if(current())showProblem('Не удалось изменить выбор. '+(window.analizUserError?.(error)||error.message));
  }finally{
   changingAll=false;
   if(current()){
    updateSelection(counts);
    if(restoreFocus&&document.activeElement===document.body&&input.isConnected)input.focus({preventScroll:true});
   }
  }
 }
 function drawRows(host,batch,insideGroup=false){
  for(const row of batch){
   const group=row.kind==='group';
   // Older flat catalogs only support filtering by the whole group.
   if(insideGroup&&!opened.work_group_hierarchy){
    host.append(make('p',row.name,'work-picker-member'));
    continue;
   }
   const line=row.has_children?make('div'):host;
   if(row.has_children){line.className='work-picker-row';host.append(line);}
   const input=checkbox(line,window.analysisSummary.itemLabel(row),false,field=>{
    if(changingAll)return;
    clearSelectionProblem();
    if(everything&&group)return deselectFromAll(row,field);
    if(everything){
     everything=false;
     for(const item of rows)selected.set(item.key,item);
    }
    if(field.checked&&selected.size===limit&&!selected.has(row.key)){
     field.checked=false;UI.notice('Можно выбрать до 50 отдельных работ или все работы.',true);return;
    }
    if(field.checked)selected.set(row.key,row);else selected.delete(row.key);
    updateSelection();
   },group?'work-group-option':null);
   entries.set(input,row);
   if(row.has_children)groupBranch(host,line,row);
  }
 }
 function groupBranch(host,line,row){
  const branch=make('div'),items=make('div'),footer=make('div');
  branch.id='work-picker-branch-'+(++branchId);branch.className='work-picker-branch';
  branch.hidden=true;branch.append(items,footer);host.append(branch);
  let requested=false;
  const toggle=button('›',()=>{
   branch.hidden=!branch.hidden;
   toggle.setAttribute('aria-expanded',String(!branch.hidden));
   if(!branch.hidden&&!requested)void read(0);
  });
  toggle.className='text-button work-picker-toggle';
  toggle.setAttribute('aria-controls',branch.id);
  toggle.setAttribute('aria-label','Состав группы «'+row.name+'»');
  toggle.setAttribute('aria-expanded','false');line.append(toggle);
  async function read(pageIndex,restoreFocus=false){
   if(!current()||!branch.isConnected)return false;
   requested=true;
   // Keep the current page in place while the pager is fetching its replacement.
   // Shrinking the branch here clamps the outer list's scroll position.
   if(!restoreFocus)items.replaceChildren(statusLine('Загрузка состава…'));
   try{
    const page=await UI.api.unifiedWorkPickerAtPage(opened.revision,'',pageIndex,row.key);
    if(!current()||!branch.isConnected)return false;
    items.replaceChildren();
    drawRows(items,page.rows,true);
    if(!page.rows.length)items.append(make('p','Нет доступных работ и подгрупп.'));
    if(page.total_rows>limit)window.sqlRowScroll.attach(items,{
     index:pageIndex,size:limit,count:page.rows.length,total:page.total_rows,
     controlsOnly:true,footer,label:'Страницы группы '+row.name,go:i=>read(i,true)
    });
    if(restoreFocus&&!branch.hidden){
     const zoom=list.currentCSSZoom||1;
     list.scrollTop+=(line.getBoundingClientRect().top-list.getBoundingClientRect().top)/zoom-list.clientTop;
     if(document.activeElement===document.body||branch.contains(document.activeElement))toggle.focus({preventScroll:true});
    }
    updateSelection();
    return true;
   }catch(error){
    if(current()&&branch.isConnected){
     if(restoreFocus)throw error;
     requested=false;window.sqlRowScroll.reset(items);
     items.replaceChildren(make('p','Не удалось открыть группу. '+(window.analizUserError?.(error)||error.message)),
      button('Повторить',()=>read(pageIndex)));
    }
    return false;
   }
  }
 }
 function draw(){
  list.replaceChildren();
  list.scrollTop=0;
  const search=Boolean(query.value.trim());
  all.textContent=search?(matchingTotal>limit?'Выбрать показанные':'Выбрать найденные'):'Выбрать все';
  if(hasUnselectable)list.append(omission);
  drawRows(list,rows);
  updateSelection();
  if(!rows.length){
   const empty=search?'Совпадений нет.':nameCount?'Нет доступных групп. Введите название работы в поиск.':'Нет позиций для индивидуального выбора.';
   list.append(make('p',empty));
  }
  window.sqlRowScroll.attach(list,{index,size:limit,count:rows.length,total:matchingTotal,footer:pages,label:'Страницы списка работ',go:i=>{
   if(!current())return false;
   return load(i,true);
  }});
 }
 async function load(requested,keepPage=false){
  const mine=++ticket;showLoading(keepPage);
  try{
   const page=!opened?{rows:[],total_rows:0}:await UI.api.unifiedWorkPickerAtPage(opened.revision,query.value.trim(),requested);
   if(mine!==ticket||!current())return;
   rows=page.rows;matchingTotal=page.total_rows;hasUnselectable=page.has_omitted_names===true;index=requested;draw();
  }catch(error){
   if(mine===ticket&&current()){
    showStatus('Не удалось открыть список. '+(window.analizUserError?.(error)||error.message),
     button('Повторить загрузку',()=>load(requested)));
   }
  }
 }
 query.oninput=()=>{
  cancelSearch();
  clearSelectionProblem();
  showLoading();
  searchTimer=setTimeout(()=>{
   searchTimer=null;
   if(current())void load(0);
  },180);
 };
 void load(0);query.focus();
}
async function readBounds(snap){
 const mine=++lastTicket;
 setBoundsPending(true);
 window.referenceResults.beginScopeChange(snap.revision);
 const reportType=source==='daily'?'day':kind;
 try{
  const daily=UI.api.unifiedPeriodOptions(snap.revision,'day',null,null,1);
  const selectedKeys=allNames?[]:[...nameRows.keys()];
  const selection=JSON.stringify(selectedKeys);
  if(nameMetadata?.selection!==selection){
   const request=selectedKeys.length?UI.api.unifiedSelectedNameOptions(snap.revision,selectedKeys):UI.api.unifiedNameOptions(snap.revision,'',null,1);
   const cached={selection,request};nameMetadata=cached;
   Promise.resolve(request).catch(()=>{if(nameMetadata===cached)nameMetadata=null;});
  }
  const metadata=nameMetadata.request;
  const [last,selected,names]=await Promise.all([daily,reportType==='day'?daily:UI.api.unifiedPeriodOptions(snap.revision,reportType,null,null,1),metadata]);
  if(mine!==lastTicket||UI.revision!==snap.revision)return;
  latestDay=last.max;latestType=selected.max;nameCount=names.total_rows;
  workCounts=names.work_counts||null;workCountNotice='';
  if(selectedKeys.length){
   const available=new Map(names.rows.map(row=>[row.key,row]));
   // Preserve changes the user made while this metadata read was in flight.
   for(const key of selectedKeys)if(nameRows.has(key)){
    if(available.has(key))nameRows.set(key,available.get(key));else nameRows.delete(key);
   }
  }
  if(selection!==JSON.stringify(allNames?[]:[...nameRows.keys()]))refreshWorkCount();
  if(!userDates){
   if(source==='imported'&&kind==='week')importedWeekday=latestType?C.dateOf(latestType).getUTCDay():1;
   dates(latestType||today());
  }
  boundsFailed=false;setBoundsPending(false);return publish();
 }catch(error){
  if(mine!==lastTicket||UI.revision!==snap.revision)return;
  boundsFailed=true;setBoundsPending(false);scope=null;
  if(detailPanels.includes(window.referenceDetail?.active))void syncDetails();
  const message='Не удалось прочитать периоды. '+(window.analizUserError?.(error)||error.message);
  window.referenceResults.failScopeChange(message);UI.notice(message,true);
 }
}
function setBoundsPending(busy){
 boundsPending=busy;
 const blocked=busy||boundsFailed||!snapshot;
 for(const b of [...many('[data-date]'),...many('[data-shift]'),one('[data-period-selection]'),one('[data-base-start]'),one('[data-base-end]'),one('[data-compare]'),one('[data-measure]'),one('[data-pick=orgs]'),one('[data-pick=works]')])b.disabled=blocked;
 one('#referenceSource').disabled=busy||!snapshot;
 one('.filter-reset').disabled=busy||!snapshot;
 const reason=one('[data-period-status]');
 reason.textContent=boundsFailed?'Не удалось загрузить периоды.':busy||!snapshot?'Загрузка периодов…':!latestDay?'Нет дневных отчётов.':'';
 reason.hidden=!reason.textContent;
 one('[data-apply-filters]').disabled=true;
 const retry=one('[data-retry-periods]');retry.hidden=!boundsFailed;retry.disabled=busy;
 for(const id of [...detailPanels,'analyticsDetails','changeDetails']){
  const node=document.getElementById(id);if(node)node.inert=busy;
 }
 refreshOpenWorkPicker?.();
}
function configure(snap){
 discardDraft();
 ++lastTicket;++workCountTicket;nameMetadata=null;workCounts=null;workCountNotice='';boundsFailed=false;
 if(!snap){snapshot=null;revision=null;scope=null;setBoundsPending(false);window.referenceResults.refresh(null);return;}
 // A new shared generation can keep the same catalog. A different database can
 // reuse a group key for unrelated work even when the numeric revisions match.
 const workspace=window.sharedWorkspace?.state;
 const key=workspace?.mode==='shared'?workspace.folder:null;
 if(workspaceKey!==key){allNames=true;nameRows.clear();allOrgs=true;}
 workspaceKey=key;
 snapshot=snap;revision=snap.revision;
 orgNames=snap.org_names.slice();orgs=new Set(allOrgs?orgNames:[...orgs].filter(x=>orgNames.includes(x)));
 return readBounds(snap);
}
function reset(){
 if(draftStart)draftReset=true;else window.referenceResults.resetSelection?.();
 source='daily';kind='week';mode='range';rule='prev';metric='amount';custom=null;customEnd=null;userDates=false;
 allNames=true;nameRows=new Map();if(!draftStart)refreshWorkCount();orgs=new Set(orgNames);allOrgs=true;
 dates(latestDay||today());return boundsPending&&snapshot&&!draftStart?readBounds(snapshot):stage();
}
function setPeriodSelection(value){
 const [unit,selectionMode]=value.split(':');
 if(!kinds.includes(unit)||!['single','range'].includes(selectionMode)||boundsPending||boundsFailed)return;
 const unitChanged=kind!==unit;
 if(!unitChanged&&mode===selectionMode)return;
 kind=unit;mode=selectionMode;
 if(unitChanged){
  if(kind==='year')source='daily';
  if(!allowRule(rule))rule='prev';
  if(custom)custom=filterPeriod(custom)[0];
  customEnd=null;
 }
 dates(from,to);
 return unitChanged&&snapshot&&source==='imported'&&!draftStart?readBounds(snapshot):stage();
}
function sourceChanged(){
 source=one('#referenceSource').value;
 if(!allowRule(rule))rule='prev';
 customEnd=null;
 userDates=false;
 return snapshot&&!draftStart?readBounds(snapshot):stage();
}
// A single disclosure owns the controls in both layouts. When it is pinned
// above a scrolled report, keep its existing space in the document while it
// expands or collapses; the same report row remains under the pointer.
function atSide(){
 return getComputedStyle(panel).getPropertyValue('--filter-at-side').trim()==='1';
}
function headerBottom(){
 return document.getElementById('sharedHeader').getBoundingClientRect().bottom;
}
function keepFilterSpace(){
 if(atSide() || panel.hasAttribute('data-floating') || window.scrollY===0 || panel.getBoundingClientRect().top>headerBottom()+0.5)return;
 panel.style.setProperty('--filter-slot', panel.offsetHeight+'px');
 panel.setAttribute('data-floating','');
}
function openFilters(){
 const fold=one('.filter-fold');
 keepFilterSpace();
 fold.open=true;
 draftStart??=filterState();
 fold.querySelector('summary').focus({preventScroll:true});
}
function closeFilters(restoreFocus=false){
 if(draftStart){discardDraft();paint(...baseRange());}
 const fold=one('.filter-fold');
 if(fold.open)keepFilterSpace();
 fold.open=false;
 if(restoreFocus){
  const summary=fold.querySelector('summary');
  const target=summary.getClientRects().length?summary:document.getElementById('summaryFilters');
  target?.focus({preventScroll:true});
 }
}
function initPlacement(){
 const root=document.getElementById('refRoot'),fold=one('.filter-fold'),summary=one('.filter-fold > summary');
 const header=document.getElementById('sharedHeader'),brand=header.querySelector('.brand');
 const placement=document.getElementById('appearanceFilterPlacement');
 const layoutKey='analiz.desktop.filterPlacement';
 function fitSidebar(){
  const gap=Math.ceil(Math.max(0,panel.getBoundingClientRect().top));
  panel.style.setProperty('--filter-top-gap',gap+'px');
 }
 function releaseSpace(){
  panel.removeAttribute('data-floating');
  panel.style.removeProperty('--filter-slot');
 }
 function syncSidebar(){
  const style=getComputedStyle(panel),zoom=panel.currentCSSZoom||Number(style.zoom)||1;
  const maxWidth=parseFloat(style.getPropertyValue('--filter-sidebar-max-width'));
  const minWidth=parseFloat(style.getPropertyValue('--filter-sidebar-min-width'));
  const gap=parseFloat(style.getPropertyValue('--filter-sidebar-gap'));
  const available=brand.getBoundingClientRect().left-root.getBoundingClientRect().left;
  const width=Math.min(maxWidth,Math.floor(available/zoom-2*gap));
  const fits=root.dataset.filterPlacement==='side'&&width>=minWidth;
  if(fits)panel.style.setProperty('--filter-sidebar-width',width+'px');
  else panel.style.removeProperty('--filter-sidebar-width');
  if(fits===Boolean(root.dataset.filterSidebar))return;
  if(fits)root.dataset.filterSidebar='true';else delete root.dataset.filterSidebar;
  releaseSpace();
  fold.open=fits;
 }
 function display(value){
  const layout=value==='side'?'side':'top';
  placement.checked=layout==='side';
  root.dataset.filterPlacement=layout;
  releaseSpace();
  syncSidebar();
 }
 let initial='top';
 try{initial=window.localStorage.getItem(layoutKey);}catch{/* Storage may be unavailable. */}
 fold.open=false;
 display(initial);
 placement.onchange=()=>{
  const layout=placement.checked?'side':'top';
  display(layout);
  try{window.localStorage.setItem(layoutKey,layout);}
  catch{UI.notice('Расположение фильтра изменено на этот сеанс. Сохранить настройку на устройстве не удалось.');}
 };
 summary.addEventListener('click',event=>{
  if(fold.open){event.preventDefault();closeFilters(true);return;}
  keepFilterSpace();
  draftStart??=filterState();
 });
 fold.addEventListener('toggle',()=>{
  if(fold.open){draftStart??=filterState();return;}
  if(draftStart){discardDraft();paint(...baseRange());}
 });
 window.addEventListener('scroll',()=>{
  if(window.scrollY===0)releaseSpace();
  if(atSide())fitSidebar();
 },{passive:true});
 const sizeObserver=new ResizeObserver(()=>{
  root.style.setProperty('--app-header-height',header.offsetHeight+'px');
  root.style.setProperty('--app-header-viewport-height',header.getBoundingClientRect().height+'px');
  syncSidebar();
  // viewport units and DOMRect use window coordinates; panel height is in its own CSS pixels.
  panel.style.setProperty('--filter-zoom',panel.currentCSSZoom || Number(getComputedStyle(panel).zoom) || 1);
  const summaryHeight=Math.ceil(summary.getBoundingClientRect().height)+'px';
  panel.style.setProperty('--filter-heading-height',summaryHeight);
  root.style.setProperty('--sticky-filter-height',atSide()?'0px':Math.ceil(fold.getBoundingClientRect().height)+'px');
  if(atSide())fitSidebar();
 });
 sizeObserver.observe(summary);sizeObserver.observe(panel);sizeObserver.observe(root);sizeObserver.observe(header);
}
function init(){
 if(initialized)return;
 initialized=true;dates(today());
 one('#referenceSource').onchange=sourceChanged;
 one('[data-apply-filters]').onclick=applyDraft;
 const compare=one('[data-compare]');compare.replaceChildren();
 for(const [value,text] of baselines){const option=make('option',text);option.value=value;compare.append(option);}
 compare.onchange=()=>{if(compare.value==='custom'){compare.value=rule;chooseDate('base',compare);}else{rule=compare.value;customEnd=null;stage();}};
 initPlacement();
 const period=one('[data-period-selection]');period.onchange=()=>setPeriodSelection(period.value);
 many('[data-date]').forEach(b=>b.onclick=()=>chooseDate(b.dataset.date,b));
 many('[data-shift]').forEach(b=>b.onclick=()=>shift(Number(b.dataset.shift)));
 const start=one('[data-base-start]'),end=one('[data-base-end]');
 start.onclick=()=>chooseDate('base',start);end.onclick=()=>chooseDate('baseEnd',end);
 const measure=one('[data-measure]');measure.onchange=()=>{metric=measure.value;stage();};
 const org=one('[data-pick=orgs]'),work=one('[data-pick=works]');
 org.onclick=()=>chooseOrgs(org);work.onclick=()=>chooseWorks(work);
 const native=document.getElementById('refNative');if(native)syncFields=C.enhance(native);
 one('.filter-reset').onclick=reset;
 one('[data-retry-periods]').onclick=()=>snapshot&&readBounds(snapshot);
 UI.onSnapshot(configure);paint(...baseRange());setBoundsPending(false);
 if(UI.snapshot)void configure(UI.snapshot);
}
function refresh(){syncFields?.();return draftStart?stage():publish();}
window.referenceFilters=Object.freeze({init,refresh,openFilters,closeFilters,atSide,setMetric,setOrganizations,setWorks,openImportedPeriod,syncDetails,get scope(){return scope;}});
})();
