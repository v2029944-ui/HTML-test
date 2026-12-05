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
const f = window.dailyFixture = {year, revision:7, calls:[], a:'A', b:'B', held:null, holdA:false};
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
 available_total:{count:amount===null?null:1,amount,average:amount}
});
const value=(id,range)=>mode==='empty'||f.missingB&&id==='b'||!range||range.from>second||range.to<second?null:
 id==='a'?130:id==='b'?60:190;
const point=(start,amount)=>({start,days:1,available_reports:amount===null?0:1,missing:amount===null?1:0,
 complete:amount!==null,total:report(amount).available_total,available_total:report(amount).available_total});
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
  return {summary:{before,after},divisions:[],organization_ranges:{before:[before],after:[after]},
   amount_leaders:{up:[],down:[]},count_leaders:{up:[],down:[]}};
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
        metric = page.locator('#s1 .metric-value').first
        expect(metric).to_have_text('190,00')
        expect(page.locator('#s1 tfoot')).to_contain_text('190,00')
        expect(page.locator('#summaryWeeklyReports')).to_contain_text('В выбранном диапазоне есть недельные отчёты')
        page.locator('#summaryWeeklyReports button').click()
        expect(page.locator('#reports')).to_contain_text('9 000,00')
        page.evaluate("referenceDesktop.navigate('s1')")
        assert page.locator('#referenceSource, #unifiedSource').count() == 0
        page.evaluate('dailyFixture.holdA=true')
        pick(page, A_NAME)
        page.wait_for_function('dailyFixture.held !== null')
        expect(metric).not_to_have_text('190,00')
        pick(page, B_NAME)
        expect(metric).to_have_text('60,00')
        expect(page.locator('#s1 tfoot')).to_contain_text('60,00')
        page.evaluate('dailyFixture.held()')
        expect(metric).to_have_text('60,00')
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
        page.evaluate("referenceDesktop.navigate('s2')")
        expect(page.locator('#referenceChangesMessage')).to_contain_text('по отдельному источнику пока недоступен')
        expect(page.locator('#s2 [data-export-changes]')).to_be_disabled()
        page.evaluate("referenceDesktop.navigate('s1')")
        expect(page.locator('#nativeDailyDetailNotice')).to_be_visible()
        page.evaluate("dailyFixture.missingB=true;unifiedUI.refreshWorkspace()")
        expect(metric).to_have_text('—')
        expect(page.locator('#s1 .quality-notice')).to_contain_text('нет дневных отчётов от выбранного источника')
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
        print('Chromium fixture passed: 190/130/60, stale A, stable renamed B, scoped calendar, separate 9000, legacy and empty.')


if __name__ == '__main__':
    run()
