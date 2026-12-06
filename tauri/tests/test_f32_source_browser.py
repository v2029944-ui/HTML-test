"""Check the prepared renderer using a synthetic desktop transport."""
from pathlib import Path
import shutil
import subprocess
import tempfile
from urllib.parse import urlsplit
from mimetypes import guess_type
from playwright.sync_api import sync_playwright, expect

root = Path(__file__).resolve().parents[2]
fixture=(root/'tests/fixtures/period-dynamics-desktop.js').read_text()
extra=r'''
const oldInvoke=window.__TAURI__.core.invoke.bind(window.__TAURI__.core);
const parts=window.partsFixture={mode:'shared',available:true,pending:false,report_parts:true,folder:'/fixture/team',generation:2,workspace_token:'fixture',calls:[],names:['Подрядчик','Собственные работы'],conflict:false,selectedPath:'/fixture/a.xlsx',confirm:true};
window.__TAURI__.core.invoke=async (cmd,args={})=>{
 if(cmd.startsWith('native_parts_import')||cmd==='shared_workspace_rename_parts_source')parts.calls.push([cmd,args]);
 if(cmd==='shared_workspace_status'||cmd==='shared_workspace_sync')return {...parts};
 if(cmd==='native_parts_import_sources')return parts.names.map((name,i)=>({id:['a','b'][i],name}));
 if(cmd==='shared_workspace_rename_parts_source'){
   if(!args.name.trim()||parts.names.includes(args.name))throw Error('Такое название уже существует.');
   parts.names[args.sourceId==='a'?0:1]=args.name;parts.generation++;parts.workspace_token='renamed';fixture.revision++;return {...parts};
 }
 if(cmd==='native_parts_import_preview'){
   if(args.source==='/fixture/wide-invalid.xlsx')throw Error('Проверьте столбцы Excel.');
   const day=args.options.kind==='wide'?(args.source==='/fixture/wide-rest.xlsx'?'2024-01-07':'2024-01-06'):args.options.options.start;
   if(args.replaceLegacy)return {
    reviewToken:'e'.repeat(128),source:{id:args.sourceId,name:parts.names[0]},reportCount:1,
    replacementCount:0,otherSourceCount:0,changedCount:1,quality:{},
    sampleDays:[{day,replaces:false,sourceAmount:null,sourceIncompleteAmount:{knownAmount:100},
       combinedAmount:null,combinedIncompleteAmount:{knownAmount:100}}],
    legacyReplacement:{reportId:'legacy-day',day,previousAmount:null,activeAmount:null,missingSource:parts.names[1]},
    legacyPreviousIncompleteAmount:{knownAmount:160}
   };
   if(parts.conflict&&day==='2024-01-06')throw Error('2024-01-06: За эту дату уже есть дневной отчёт без источника.');
   return {reviewToken:'f'.repeat(128),source:{id:args.sourceId,name:parts.names[args.sourceId==='a'?0:1]},reportCount:1,replacementCount:1,otherSourceCount:1,changedCount:1,quality:{},sampleDays:[{day,replaces:true,previousAmount:100,sourceAmount:130,combinedAmount:190}]};
 }
 if(cmd==='native_parts_import_apply'){parts.generation++;fixture.revision++;return {source:{id:'a',name:parts.names[0]},changedCount:1};}
 if(cmd==='native_import_sheets')return [{name:'Дни',component:'xl/worksheets/sheet1.xml'}];
 if(cmd==='native_legacy_import_sheets')return ['xl/worksheets/sheet1.xml'];
 if(cmd==='native_legacy_import_preview')return {reviewToken:'a'.repeat(64),reportCount:1,rowCount:1,conflicts:{},quality:{}};
 if(cmd==='native_import_source_context')return null;
 return oldInvoke(cmd,args);
};
window.__TAURI__.dialog.open=async()=>parts.selectedPath;
window.__TAURI__.dialog.save=async()=>{parts.backupPickers=(parts.backupPickers||0)+1;return parts.backupDestination;};
window.confirm=message=>{parts.confirmText=message;return parts.confirm;};
'''

with tempfile.TemporaryDirectory() as prepared, sync_playwright() as pw:
    web = Path(prepared)
    subprocess.run(['node', '-e', 'require("./tauri/prepare.cjs").prepare({output:process.argv[1]})', prepared],
                   cwd=root, check=True)
    browser = pw.chromium.launch(executable_path=shutil.which('chromium'))
    page=browser.new_page(viewport={'width':1360,'height':900})
    def serve(route):
        name=urlsplit(route.request.url).path.lstrip('/') or 'index.html'
        path=(web/name).resolve()
        if web in path.parents and path.is_file():route.fulfill(path=path,content_type=guess_type(path)[0] or 'application/octet-stream')
        else:route.abort()
    page.route('https://desktop.local.test/**',serve)
    page.add_init_script(fixture+'\n'+extra)
    page.goto('https://desktop.local.test/')
    page.wait_for_function('window.appReady')
    page.evaluate("referenceDesktop.openPanel('storage')")
    expect(page.locator('#reportPartsSettings')).to_be_visible()
    first=page.locator('#reportPartsNames input').first
    expect(first).to_have_value('Подрядчик')
    first.fill('Собственные работы')
    page.locator('#reportPartsNames button').first.click()
    expect(page.locator('#reportPartsSettingsStatus')).to_contain_text('уже существует')
    first.fill('База A')
    page.locator('#reportPartsNames button').first.click()
    expect(page.locator('#reportPartsNames input').first).to_have_value('База A')
    page.wait_for_function("sharedWorkspace.state.workspace_token === 'renamed'")
    page.evaluate("referenceDesktop.openPanel('upload')")
    page.evaluate("unifiedReports.openSource('/fixture/a.xlsx')")
    page.evaluate('''() => { for (const [id,value] of [['importFormat','legacy'],['importType','day'],['importWeek','2024-01-06']]) {
       const field=document.getElementById(id);field.value=value;field.dispatchEvent(new Event('change'));
    }}''')
    picker=page.locator('#f32ImportSource')
    expect(picker.locator('option[value=a]')).to_have_text('База A')
    picker.select_option('a')
    page.evaluate('partsFixture.conflict=true')
    page.locator('#inspectFile').click()
    expect(page.locator('#unifiedImportStatus')).to_contain_text('без источника')
    expect(page.locator('#saveImport')).to_be_disabled()
    expect(page.get_by_role('heading', name='За эту дату уже есть отчёт')).to_be_focused()
    expect(page.get_by_text('Прежний отчёт сохранится.', exact=False)).to_be_visible()
    page.get_by_role('button', name='Отменить загрузку', exact=True).click()
    expect(page.locator('#unifiedUploadList')).to_be_focused()
    assert not page.evaluate("partsFixture.calls.some(([name])=>name==='native_parts_import_apply')")
    page.locator('#unifiedUploadImport').click()
    page.locator('#inspectFile').click()
    expect(page.locator('#unifiedImportStatus')).to_contain_text('без источника')
    select_copy = page.get_by_role('button', name='Выбрать копию без этой даты', exact=True)
    page.evaluate("partsFixture.selectedPath='/fixture/copy-with-conflict.xlsx'")
    select_copy.click()
    expect(page.get_by_text('copy-with-conflict.xlsx', exact=True).first).to_be_visible()
    page.locator('#importWeek').evaluate("field=>{field.value='2024-01-06';field.dispatchEvent(new Event('change'));}")
    for source in ('a', 'b'):
        picker.select_option(source)
        page.locator('#inspectFile').click()
        expect(page.locator('#unifiedImportStatus')).to_contain_text('без источника')
        expect(page.locator('#saveImport')).to_be_disabled()
    assert not page.evaluate("partsFixture.calls.some(([name])=>name==='native_parts_import_apply')")
    page.evaluate("partsFixture.selectedPath='/fixture/rest.xlsx'")
    select_copy.click()
    expect(page.get_by_text('rest.xlsx', exact=True).first).to_be_visible()
    expect(page.locator('#saveImport')).to_be_disabled()
    picker.select_option('a')
    page.locator('#importWeek').evaluate("field=>{field.value='2024-01-07';field.dispatchEvent(new Event('change'));}")
    page.locator('#inspectFile').click()
    expect(page.locator('#importPreview')).to_contain_text('190')
    expect(page.locator('#importPreview')).to_contain_text('2024-01-07')
    expect(page.locator('#importPreview')).to_contain_text('База A')
    picker.select_option('b')
    expect(page.locator('#saveImport')).to_be_disabled()
    picker.select_option('a')
    page.locator('#inspectFile').click()
    page.locator('#replaceExisting').check()
    page.locator('#f32ImportOtherSource').check()
    page.evaluate('partsFixture.confirm=false')
    page.locator('#saveImport').click()
    expect(page.locator('#unifiedImportStatus')).to_have_text('Сохранение отменено.')
    assert not page.evaluate("partsFixture.calls.some(([name])=>name==='native_parts_import_apply')")
    page.evaluate('partsFixture.confirm=true')
    page.locator('#saveImport').click()
    page.wait_for_function("partsFixture.calls.some(([name])=>name==='native_parts_import_apply')")
    request=page.evaluate("partsFixture.calls.find(([name])=>name==='native_parts_import_apply')[1]")
    assert request['source']=='/fixture/rest.xlsx'
    assert request['options']['options']['start']=='2024-01-07'
    assert request['sourceId']=='a' and request['reviewToken']=='f'*128
    assert request['confirmation']['replacePart'] and request['confirmation']['acceptOtherSource']

    expect(page.get_by_role('heading', name='Отчёты сохранены')).to_be_visible()
    page.evaluate("unifiedReports.openSource('/fixture/wide-invalid.xlsx')")
    expect(page.get_by_text('wide-invalid.xlsx', exact=True).first).to_be_visible()
    page.locator('#importLayoutChoices [data-layout="daily-wide"]').click()
    picker.select_option('b')
    page.locator('#inspectFile').click()
    expect(page.get_by_role('heading', name='Файл требует исправления')).to_be_visible()
    expect(page.locator('#unifiedWideManual')).to_have_attribute('open', '')
    expect(select_copy).to_have_count(0)

    page.evaluate("unifiedReports.openSource('/fixture/wide-conflict.xlsx')")
    expect(page.get_by_text('wide-conflict.xlsx', exact=True).first).to_be_visible()
    page.locator('#inspectFile').click()
    expect(page.get_by_role('heading', name='За эту дату уже есть отчёт')).to_be_focused()
    expect(page.locator('#saveImport')).to_be_disabled()
    page.get_by_role('button', name='Отменить загрузку', exact=True).click()
    expect(page.locator('#unifiedUploadList')).to_be_focused()
    page.locator('#unifiedUploadImport').click()
    page.locator('#inspectFile').click()
    page.evaluate("partsFixture.selectedPath='/fixture/wide-rest.xlsx'")
    select_copy.click()
    expect(page.get_by_text('wide-rest.xlsx', exact=True).first).to_be_visible()
    expect(page.locator('#saveImport')).to_be_disabled()
    page.locator('#inspectFile').click()
    expect(page.locator('#importPreview')).to_contain_text('2024-01-07')
    assert page.evaluate("partsFixture.calls.filter(([name])=>name==='native_parts_import_apply').length") == 1
    last_preview = page.evaluate("partsFixture.calls.filter(([name])=>name==='native_parts_import_preview').at(-1)[1]")
    assert last_preview['options']['kind'] == 'wide' and last_preview['sourceId'] == 'b'

    page.evaluate("unifiedReports.openSource('/fixture/wide-conflict.xlsx')")
    expect(page.get_by_text('wide-conflict.xlsx', exact=True).first).to_be_visible()
    picker.select_option('a')
    page.locator('#inspectFile').click()
    page.get_by_role('button', name='Проверить замену за этот день').click()
    expect(page.locator('#importPreview')).to_contain_text(
        'Прежний итог: — (известная сумма: 160, данные неполные). '
        'Итог после замены: — (известная сумма: 100, данные неполные).')
    expect(page.locator('#importPreview')).to_contain_text('Источник «Собственные работы» пока отсутствует.')
    save = page.locator('#saveImport')
    save.click()
    expect(page.locator('#unifiedImportStatus')).to_contain_text('Укажите, сохранять ли копию')
    page.get_by_role('radio', name='С проверенной копией').check()
    save.click()
    expect(page.locator('#unifiedImportStatus')).to_have_text('Сохранение отменено.')
    assert page.evaluate('partsFixture.backupPickers') == 1
    page.evaluate("partsFixture.backupDestination='/fixture/before.sqlite3';partsFixture.confirm=false")
    save.click()
    expect(page.locator('#unifiedImportStatus')).to_have_text('Сохранение отменено.')
    assert 'записана и проверена копия /fixture/before.sqlite3' in page.evaluate('partsFixture.confirmText')

    page.get_by_role('radio', name='Без копии', exact=False).check()
    page.evaluate('partsFixture.confirm=false')
    save.click()
    expect(page.locator('#unifiedImportStatus')).to_have_text('Сохранение отменено.')
    confirmation = page.evaluate('partsFixture.confirmText')
    assert 'Восстановление прежнего отчёта не гарантировано.' in confirmation
    assert ('прежний итог — (известная сумма: 160, данные неполные), '
            'новый итог — (известная сумма: 100, данные неполные)') in confirmation
    assert 'Источник «Собственные работы» пока отсутствует.' in confirmation
    assert page.evaluate("partsFixture.calls.filter(([name])=>name==='native_parts_import_apply').length") == 1
    page.evaluate('partsFixture.confirm=true')
    save.click()
    page.wait_for_function("partsFixture.calls.filter(([name])=>name==='native_parts_import_apply').length===2")
    replacement = page.evaluate("partsFixture.calls.filter(([name])=>name==='native_parts_import_apply').at(-1)[1]")
    assert replacement['legacyChoice'] == {'kind': 'without_backup'} and replacement['reviewToken'] == 'e' * 128
    assert page.evaluate('partsFixture.backupPickers') == 2
    print('Prepared Chromium: legacy and wide day conflicts, replacement totals, optional copy, cancellation and confirmation passed')
