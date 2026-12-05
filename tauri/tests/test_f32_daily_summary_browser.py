"""Exercise the daily F-32 shell using the prepared renderer and a synthetic IPC transport."""
from mimetypes import guess_type
from pathlib import Path
import shutil
import subprocess
import tempfile
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

ROOT = Path(__file__).resolve().parents[2]
DESKTOP = (ROOT / 'tests/fixtures/period-dynamics-desktop.js').read_text()
A_NAME = 'Первый источник — диспетчерское управление и эксплуатация сооружений'
B_NAME = 'Второй источник — районная производственная служба и подрядные работы'
RENAMED = 'Переименованный постоянный источник второй производственной службы'

IPC = r"""
const next = window.__TAURI__.core.invoke.bind(window.__TAURI__.core);
const year = String(new Date().getFullYear());
const first = year+'-01-05', second = year+'-01-12';
const f = window.dailyFixture = {year, revision:7, calls:[], a:'A', b:'B', held:null, holdA:false,heldTrend:null,holdTrendA:false};
const status = {
 mode:mode==='personal'?'personal':'shared', folder:mode==='personal'?null:'/synthetic/shared',
 workspace_token:'daily-workspace', generation:12, pending:false, available:true,
 report_parts:mode==='parts', daily_source_filters:mode==='parts'
};
const sources=()=>[{id:'a',name:f.a},{id:'b',name:f.b}];
const report=(amount,org)=>({
 org, complete:false, periods:7, missing:amount===null?7:6,
 available_reports:amount===null?0:1,
 total:{count:null,amount:null,average:null},
 available_total:{count:amount===null?null:amount===60?2:1,amount,average:amount,
  ...(amount===60?{partial_average_quantity:1}:{})},
 amount_missing_rows:amount===60,priced_rows:1,report_rows:amount===60?2:1
});
const value=(id,range)=>{
 if(mode==='empty'||!range)return null;
 if(range.from<=second&&range.to>=second)return f.missingB&&id==='b'?null:id==='a'?130:id==='b'?60:190;
 if(range.from<=first&&range.to>=first)return id==='a'?100:id==='b'?40:140;
 return null;
};
const point=(start,amount)=>({start,days:1,available_reports:amount===null?0:1,missing:amount===null?1:0,
 complete:amount!==null,total:report(amount).available_total,available_total:report(amount).available_total});
const work={key:'work:Синтетическая работа',name:'Синтетическая работа',kind:'work',org:'Север'};
const addDay=(stamp,n)=>new Date(Date.parse(stamp)+n*86400000).toISOString().slice(0,10);
function series(req){
 const {range,grouping,data}=req,points=[];
 let start=range.from;
 if(grouping==='week')start=addDay(start,-((new Date(start).getUTCDay()+6)%7));
 if(grouping==='month')start=start.slice(0,7)+'-01';
 while(start<=range.to){
  const next=grouping==='month'?addDay(start,32).slice(0,7)+'-01':addDay(start,grouping==='week'?7:1);
  const first_start=start<range.from?range.from:start,last_start=addDay(next,-1)>range.to?range.to:addDay(next,-1);
  const amount=value(data.source_id,{from:first_start,to:last_start});
  const periods=1+(Date.parse(last_start)-Date.parse(first_start))/86400000;
  points.push({...point(start,amount),first_start,last_start,periods,missing:periods-(amount===null?0:1)});
  start=next;
 }
 return {points,granularity:grouping==='day'?'period':grouping,buckets_with_reports:points.filter(p=>p.available_reports).map(p=>p.start),
  zero_buckets_with_nonzero_works:[]};
}
const measure=(base,current)=>({base,current,delta:base==null||current==null?null:current-base,
 percent:base==null||current==null?null:100*(current-base)/base});
window.__TAURI__.core.invoke=async (name,args={})=>{
 f.calls.push({name,args});
 if(name==='shared_workspace_status'||name==='shared_workspace_sync')return {...status};
 if(name==='native_read_revision')return f.revision;
 if(name==='native_settings_bootstrap')return {revision:f.revision,org_names:['Север'],reports:mode==='empty'?1:3,groups:0};
 if(name==='native_parts_import_sources')return sources();
 if(name==='native_daily_filter_context'){
  const {scope}=args.request;
  return {revision:scope.revision,data:scope.data,sources:sources(),first_day:first,last_day:second,days:[]};
 }
 if(name==='native_daily_source_rollup'){
  const {scope,grouping}=args.request;
  const amount=value(scope.data.source_id,scope.range);
  const start=grouping==='day'?second:year+'-01-01';
  return {granularity:grouping,points:[point(start,amount)],next_cursor:null};
 }
 if(name==='native_daily_analysis_compare'){
  const req=args.request;
  if(req.data.source_id==='a'&&f.holdA){
   f.holdA=false;
   await new Promise(resolve=>{f.held=resolve;});
  }
  const before=report(value(req.data.source_id,req.base),'Север'),after=report(value(req.data.source_id,req.current),'Север');
  return {summary:{before,after,average:req.data.source_id==='b'?{delta:null,percent:null}:measure(before.available_total.average,after.available_total.average)},
   divisions:[],organization_ranges:{before:[before],after:[after]},
   amount_leaders:{up:[],down:[]},count_leaders:{up:[],down:[]}};
 }
 if(name==='native_daily_analysis_compare_window'){
  const {data,base,current}=args.request,a=value(data.source_id,base),b=value(data.source_id,current);
  const rows=a==null&&b==null?[]:[{...work,amount:measure(a,b),count:measure(1,1),
   average:data.source_id==='b'?{delta:null,percent:null}:measure(a,b),
   observed_before:report(a).available_total,observed_after:report(b).available_total}];
  return {rows,total_rows:rows.length};
 }
 if(name==='native_daily_analysis_trends'){
  const req=args.request,t=series(req),kind=req.target.kind;
  if(req.data.source_id==='a'&&f.holdTrendA){
   f.holdTrendA=false;
   await new Promise(resolve=>{f.heldTrend=resolve;});
  }
  if(kind==='total')return {kind,timeline:t};
  if(kind==='works')return {kind,timelines:req.target.keys.map(key=>({...t,key,name:work.name}))};
  return {kind,timelines:{...t,series:req.organizations.map(organization=>({organization,points:t.points}))}};
 }
 if(name==='native_daily_changes'){
  const {scope,metric}=args.request,a=value(scope.data.source_id,scope.base),b=value(scope.data.source_id,scope.current);
  const rows=a==null||b==null?[]:[{name:work.name,org:work.org,before:a,after:b,delta:b-a,percent:100*(b-a)/a}];
  return {rows,total:rows.length,searched:rows.length,significant:rows.length,leader:null,comparable:rows.length?[work.org]:[],
   counts:{up:rows.length,down:0,new:0,gone:0}};
 }
 if(name==='unified_changes_page'&&args.dailyData){
  const id=args.dailyData.source_id,a=value(id,{from:first,to:first}),b=value(id,{from:second,to:second});
  const rows=a==null||b==null?[]:[{...work,baseStart:first,currentStart:second,status:'growth',count:measure(1,1),amount:measure(a,b)}];
  return {rows,total_rows:rows.length,summary:{grown:rows.length,fallen:0,new:0,gone:0,rows:rows.length,
   totals:{rows:rows.length,missing_pairs:rows.length?0:1}},missing_examples:[]};
 }
 if(name==='unified_period_options'){
  if(args.reportType==='week')return {total_rows:1,rows:[{start:first,end:year+'-01-11'}],min:first,max:first};
  const last=mode==='empty'?null:second;
  return {total_rows:last?2:0,rows:[],min:last?first:null,max:last};
 }
 if(name==='native_analysis_compare'&&mode!=='parts'){
  const before=report(null,'Север'),after=report(value(null,{from:args.from,to:args.to}),'Север');
  return {summary:{before,after},divisions:[],amount_leaders:{up:[],down:[]},count_leaders:{up:[],down:[]}};
 }
 if(name==='native_analysis_organizations'&&mode!=='parts')return [report(value(null,{from:args.from,to:args.to}),'Север')];
 if(name==='unified_report_summary')return {reports:1,rows:1,amount:9000,latest:first};
 if(name==='unified_report_window')return {total_rows:1,rows:[{
  id:'weekly-9000',report_type:'week',start:second,end:year+'-01-18',rows:1,amount:9000,count:1,warnings:0,organizations:['Север']
 }]};
 return next(name,args);
};
"""


def run():
    with tempfile.TemporaryDirectory() as prepared, sync_playwright() as playwright:
        web = Path(prepared)
        subprocess.run(['node', '-e', 'require("./tauri/prepare.cjs").prepare({output:process.argv[1]})', prepared],
                       cwd=ROOT, check=True)
        browser = playwright.chromium.launch(executable_path=shutil.which('chromium'))

        def open_page(mode):
            page = browser.new_page(viewport={'width': 710, 'height': 900})

            def serve(route):
                name = urlsplit(route.request.url).path.lstrip('/') or 'index.html'
                file = (web / name).resolve()
                if web in file.parents and file.is_file():
                    route.fulfill(path=file, content_type=guess_type(file)[0] or 'application/octet-stream')
                else:
                    route.abort()

            page.route('https://desktop.local.test/**', serve)
            page.add_init_script(DESKTOP + '\n' + f'{{const mode={mode!r};' + IPC + '}\n')
            page.goto('https://desktop.local.test/')
            page.wait_for_function('window.appReady && referenceFilters.scope')
            return page

        def pick(page, name):
            page.evaluate('referenceFilters.openFilters()')
            control = page.locator('#referenceData')
            control.focus()
            control.press('Enter')
            option = page.get_by_role('button', name=name, exact=True)
            expect(option).to_be_visible()
            assert option.evaluate('button=>button.scrollWidth<=button.clientWidth+1')
            option.focus()
            option.press('Enter')
            expect(control).to_have_text(name)
            assert control.evaluate('button=>button.scrollWidth<=button.clientWidth+1')
            page.locator('[data-apply-filters]').click()

        page = open_page('parts')
        page.evaluate("([a,b])=>{dailyFixture.a=a;dailyFixture.b=b;return unifiedUI.refreshWorkspace()}", [A_NAME, B_NAME])
        page.evaluate("referenceDesktop.openPanel('storage')")
        page.locator('input[name="appearanceThemeChoice"][value="dark"]').check()
        page.get_by_role('button',name='Сводка',exact=True).first.click()
        metric = page.locator('#s1 .metric-value').first
        expect(metric).to_have_text('190,00')
        expect(page.locator('#s1 tfoot')).to_contain_text('190,00')
        expect(page.locator('#summaryWeeklyReports')).to_contain_text('В выбранном диапазоне есть недельные отчёты')
        page.locator('#summaryWeeklyReports button').click()
        expect(page.locator('#reports')).to_contain_text('9 000,00')
        page.evaluate("referenceDesktop.navigate('s1')")
        assert page.locator('#referenceSource, #unifiedSource').count() == 0
        page.locator('#chartPanel button[data-chart="table"]').click()
        page.evaluate('dailyFixture.holdA=true;dailyFixture.holdTrendA=true')
        pick(page, A_NAME)
        page.wait_for_function('dailyFixture.held !== null')
        page.wait_for_function('dailyFixture.heldTrend !== null')
        expect(metric).not_to_have_text('190,00')
        pick(page, B_NAME)
        expect(metric).to_have_text('60,00')
        expect(page.locator('#s1 tfoot')).to_contain_text('60,00')
        expect(page.locator('#dataTable')).to_contain_text('60,00')
        page.evaluate('dailyFixture.held();dailyFixture.heldTrend()')
        expect(metric).to_have_text('60,00')
        expect(page.locator('#dataTable')).not_to_contain_text('130,00')
        assert page.evaluate("""
          () => {const q=dailyFixture.calls.filter(c=>c.name==='native_daily_analysis_compare');
            const a=q.findLast(c=>c.args.request.data.source_id==='a').args.request;
            const b=q.findLast(c=>c.args.request.data.source_id==='b').args.request;
            return a.revision===b.revision && JSON.stringify(a.base)===JSON.stringify(b.base) &&
              JSON.stringify(a.current)===JSON.stringify(b.current);}
        """)
        page.evaluate("name=>{dailyFixture.b=name;return unifiedUI.refreshWorkspace()}", RENAMED)
        expect(metric).to_have_text('60,00')
        expect(page.locator('#referenceData')).to_have_text(RENAMED)
        page.get_by_role('button',name='Анализ изменений',exact=True).first.click()
        expect(page.locator('#s2 .changes-table')).to_contain_text('60,00')
        expect(page.locator('#s2 [data-export-changes]')).to_be_disabled()
        page.locator('#referenceAdjacentHistory').click()
        expect(page.locator('#changesResults')).to_contain_text('60,00')
        expect(page.locator('#changes .daily-source-output-note')).to_be_visible()
        page.get_by_role('button',name='Сводка',exact=True).first.click()
        page.locator('#toolsPage .tool-tabs [data-section="comparison"]').click()
        page.locator('#refComparisonModes button[data-value="periods"]').click()
        expect(page.locator('#comparisonTable')).to_contain_text('60,00')
        average=page.locator('#referenceComparisonTotals tr',has_text='Сумма / количество')
        expect(average.locator('td').last).to_have_text('—')
        page.get_by_role('button',name='Динамика периодов',exact=True).click()
        page.get_by_role('group',name='Линии',exact=True).get_by_role('button',name='Подразделения').click()
        page.get_by_role('group',name='Шаг динамики').get_by_role('button',name='Неделя').click()
        expect(page.locator('.period-dynamics-totals')).to_contain_text('60,00')
        expect(page.locator('.period-dynamics-totals')).to_contain_text('Печать и CSV')
        assert page.evaluate("""
          () => {
            const calls=dailyFixture.calls;
            const main=calls.findLast(c=>c.name==='native_daily_changes').args.request.scope;
            const adjacent=calls.findLast(c=>c.name==='unified_changes_page'&&c.args.dailyData).args;
            const trend=calls.filter(c=>c.name==='native_daily_analysis_trends'&&c.args.request.target.kind==='organizations').slice(-2);
            return main.data.source_id==='b'&&adjacent.dailyData.source_id==='b'&&
              main.revision===adjacent.request.revision&&trend.length===2&&trend.every(c=>
                c.args.request.data.source_id==='b'&&c.args.request.revision===main.revision&&
                String(c.args.request.organizations)===String(main.organizations));
          }
        """)
        page.evaluate("dailyFixture.missingB=true;unifiedUI.refreshWorkspace()")
        expect(metric).to_have_text('—')
        expect(page.locator('#s1 .quality-notice')).to_contain_text('нет дневных отчётов от выбранного источника')
        expect(page.locator('.period-dynamics-totals')).to_contain_text('Нет отчёта')
        expect(page.locator('.period-dynamics-totals')).not_to_contain_text('60,00')
        page.evaluate('dailyFixture.missingB=false')
        page.evaluate("referenceDesktop.openPanel('storage')")
        page.locator('input[name="appearanceThemeChoice"][value="light"]').check()
        page.evaluate("referenceDesktop.navigate('s1')")
        page.set_viewport_size({'width':540,'height':900})
        pick(page, A_NAME)
        expect(metric).to_have_text('130,00')
        page.evaluate('referenceFilters.openFilters()')
        page.locator('[data-period-selection]').select_option('month:range')
        page.locator('[data-apply-filters]').click()
        expect(metric).to_have_text('130,00')
        assert page.evaluate("referenceFilters.scope.type==='day' && referenceFilters.scope.displayType==='month'")
        page.evaluate("referenceDesktop.openPanel('upload')")
        page.locator('#unifiedUploadCalendar').click()
        expect(page.locator('.calendar-year-status')).to_contain_text('130,00')
        expect(page.locator('.calendar-year-status')).to_contain_text(A_NAME)
        page.locator('#unifiedUploadList').click()
        expect(page.locator('#reports')).to_contain_text('9 000,00')
        assert page.evaluate("dailyFixture.calls.some(c=>c.name==='native_daily_source_rollup'&&c.args.request.scope.data.source_id==='a')")
        page.close()

        for mode in ('personal', 'legacy', 'empty'):
            page = open_page(mode)
            expect(page.locator('#referenceData')).to_be_disabled()
            expect(page.locator('#referenceData')).to_have_text('Общий итог')
            expect(page.locator('#s1 .metric-value').first).to_have_text('—' if mode=='empty' else '190,00')
            assert page.evaluate("!dailyFixture.calls.some(c=>c.name.startsWith('native_daily_')||c.name==='native_parts_import_sources')")
            if mode=='empty':
                note=page.locator('#summaryWeeklyReports')
                expect(note).to_contain_text('Дневных отчётов пока нет')
                note.get_by_role('button',name='Открыть список отчётов').click()
                expect(page.locator('#reports')).to_contain_text('9 000,00')
            page.close()
        print('Chromium passed: 190/130/60, stale summary and chart A, paired comparison and partial average, '
              'period dynamics and missing reports, adjacent changes, separate 9000, scoped calendar and both legacy modes.')


if __name__ == '__main__':
    run()
