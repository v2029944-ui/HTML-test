"""Visual acceptance measurements shared by Chromium and the installed WebView2."""
import re

from playwright.sync_api import expect


SHELL_METRICS = """() => {
  const rect = el => el.getBoundingClientRect(), visible = el => el && rect(el).width && rect(el).height;
  const luminance = color => {
    const rgb=color.match(/[\\d.]+/g).slice(0,3).map(n=>Number(n)/255)
      .map(v=>v<=.04045?v/12.92:((v+.055)/1.055)**2.4);
    return .2126*rgb[0]+.7152*rgb[1]+.0722*rgb[2];
  };
  const ratio = (el, pseudo) => {
    let node=el;
    while(node){
      const background=getComputedStyle(node).backgroundColor;
      if(background!=='transparent' && background!=='rgba(0, 0, 0, 0)'){
        const a=luminance(background),b=luminance(getComputedStyle(el,pseudo).color);
        return (Math.max(a,b)+.05)/(Math.min(a,b)+.05);
      }node=node.parentElement;
    }
    throw Error('No opaque theme background for '+el.textContent);
  };
  const fields=[...document.querySelectorAll('#chartPanel fieldset[data-chart-choice]')].filter(visible).map(el=>{
    const buttons=[...el.querySelectorAll('button')].filter(visible);
    return {id:el.id,selected:buttons.filter(button=>button.getAttribute('aria-pressed')==='true').length,
      fits:buttons.every(button=>button.scrollWidth<=button.clientWidth+1 && button.scrollHeight<=button.clientHeight+1)};
  });
  const headings=[...document.querySelectorAll('#reportShell .filter-fold > summary strong,#reportShell .date-group-title')].filter(visible)
    .map(el=>({title:el.textContent.trim(),ratio:ratio(el)}));
  const comparisonCaption=document.querySelector('#reportShell .filter-summary');
  const captionSelector=visible(comparisonCaption)?'#reportShell :is(.filter-current-period,.filter-summary)':
    '#s1 :is(.compact-report-range,#summaryFilters)';
  const captions=[...document.querySelectorAll(captionSelector)].filter(visible)
    .map(el=>({text:el.textContent.trim(),ratio:ratio(el)}));
  const filterText=[...document.querySelectorAll('#reportShell .lbl, #reportShell .filter-shortcuts :is(.chip,.filter-reset):enabled')].filter(visible)
    .map(el=>({text:el.textContent.trim(),ratio:ratio(el)}));
  const actions=document.querySelector('#s1 .summary-bottom-actions'),main=actions?.parentElement;
  let summaryGaps=null;
  if(visible(actions) && visible(main) && visible(actions.previousElementSibling)){
    summaryGaps=[rect(actions).top-rect(actions.previousElementSibling).bottom,rect(main).bottom-rect(actions).bottom];
  }
  return {width:innerWidth,headings,captions,fields,filterText,summaryGaps,comparisonCaptionVisible:visible(comparisonCaption)};
}"""


def check_shell_layout(page, *, headings=False, chart=False, folded=False):
    """Called after theme/layout transitions have settled."""
    metrics = page.evaluate(SHELL_METRICS)
    if headings:
        assert len(metrics['headings']) == 3, metrics
        assert all(h['ratio'] >= 4.5 for h in metrics['headings']), metrics
        assert metrics['filterText'] and all(item['ratio'] >= 4.5 for item in metrics['filterText']), metrics
        gaps = metrics['summaryGaps']
        if gaps is not None:
            assert gaps[0] > 0 and abs(gaps[0] - gaps[1]) <= 2, metrics
    if headings:
        assert not metrics['comparisonCaptionVisible'], metrics
    if folded:
        assert len(metrics['captions']) == 2, metrics
        assert all(part['ratio'] >= 4.5 for part in metrics['captions']), metrics
    if chart:
        assert metrics['fields'], metrics
        assert all(f['fits'] and f['selected'] == 1 for f in metrics['fields']), metrics
    return metrics


def check_filter_button_text(buttons):
    failures = []
    for button in buttons:
        measured = button.evaluate("""button => {
            const range = document.createRange();
            range.selectNodeContents(button);
            const rect = button.getBoundingClientRect();
            const lines = [...range.getClientRects()];
            return {label: button.textContent, button: rect.toJSON(), lines: lines.map(r => r.toJSON()),
                contained: lines.every(r => r.left >= rect.left - 0.5 && r.right <= rect.right + 0.5 &&
                    r.top >= rect.top - 0.5 && r.bottom <= rect.bottom + 0.5)};
        }""")
        if not measured['lines'] or not measured['contained']:
            failures.append(measured)
    assert not failures, failures


def check_sidebar_shift_labels(page):
    """The entire visible label, including its arrow, must remain in the button."""
    group = page.locator('#refRoot[data-filter-sidebar] #reportShell .date-shifts')
    expect(group).to_be_visible()
    buttons = group.get_by_role('button')
    expect(buttons).to_have_count(2)
    for button in buttons.all():
        expect(button).to_be_enabled()
    check_filter_button_text(buttons.all())
    assert group.evaluate("""group => [group, group.closest('.filter-content')].every(
        el => el.scrollWidth <= el.clientWidth + 1)""")


def check_sidebar_date_labels(page):
    content = page.locator('#refRoot[data-filter-sidebar] #reportShell .filter-content')
    expect(content).to_be_visible()
    dates = content.locator('.report-dates .date-field-trigger:visible')
    expect(dates).to_have_text([re.compile(r'^\d{2}\.\d{2}\.\d{4}$')] * 4)
    apply = content.get_by_role('button', name='Применить', exact=True)
    reset = content.get_by_role('button', name='Сбросить', exact=True)
    expect(apply).to_be_visible()
    expect(reset).to_be_visible()
    check_filter_button_text([*dates.all(), apply, reset])
    assert content.evaluate('el => el.scrollWidth <= el.clientWidth + 1')


def check_widescreen_margins(page):
    """At standard scale the old side margins included 32 px of page padding."""
    layout = page.evaluate("""() => {
      const rect = selector => document.querySelector(selector).getBoundingClientRect();
      const root = rect('#refRoot'), report = rect('#s1 main'), filters = rect('#reportShell > .report-filter');
      return {viewport:innerWidth, width:root.width, report:[report.left-root.left,root.right-report.right],
              filters:[filters.left-root.left,root.right-filters.right], overflow:document.documentElement.scrollWidth};
    }""")
    limit = 2000 if layout['viewport'] <= 2000 else 1720
    old_edge = max(0, layout['width'] - limit) / 2
    for edge in layout['report']:
        assert abs(edge - old_edge / 1.5) <= 1, layout
    for edge in layout['filters']:
        assert abs(edge - (old_edge + 32) / 1.5) <= 1, layout
    assert layout['overflow'] <= layout['viewport'], layout


def check_filter_placement(page, record):
    """Exercise the same report controls as a pinned bar and as a sidebar."""
    placement = page.locator('#appearanceFilterPlacement')
    size = page.locator('#appearanceSize')
    fold = page.locator('#reportShell .filter-fold')
    trigger = fold.locator(':scope > summary')
    previous_size, previous_placement = size.input_value(), ('side' if placement.is_checked() else 'top')
    previous_open = fold.evaluate('el => el.open')
    content = fold.locator('.filter-content')
    sidebar = page.locator('#reportShell')
    settings = page.locator('#storage')
    settings_already_open = settings.is_visible()
    # Like the other CDP geometry checks, wait for layout directly. Chromium's
    # wait_for_function polling can require page-side eval, disallowed by Tauri.
    settle = '() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)))'
    settings_button = page.locator('#refSettings')
    back = page.locator('#backBtn')

    def appearance(*, mode=None, scale=None):
        if not settings.is_visible():
            settings_button.click()
        expect(settings).to_be_visible()
        expect(sidebar).to_be_hidden()
        if scale is not None:
            choice = page.locator(f'input[name="appearanceSizeChoice"][value="{scale}"]')
            choice.focus()
            choice.check()
            expect(choice).to_be_focused()
            expect(page.locator('#refRoot')).to_have_attribute('data-ui-size',scale)
        if mode is not None:
            placement.set_checked(mode == "side")
        back.click()
        expect(settings).to_be_hidden()
        expect(page.locator('#s1')).to_be_visible()
        page.evaluate(settle)

    try:
        page.set_viewport_size({'width':1920,'height':1080})
        appearance(mode='top', scale='standard')
        check_widescreen_margins(page)
        page.set_viewport_size({'width':2560,'height':1440})
        page.evaluate(settle)
        check_widescreen_margins(page)
        page.set_viewport_size({'width':1440,'height':650})
        appearance(mode='top')
        # Leave the initially expanded controls in the document and scroll
        # past them, just as someone reading the summary with the mouse would.
        page.evaluate("window.scrollTo(0,0)")
        if not fold.evaluate('el => el.open'):
            trigger.click()
        page.locator('#sharedHeader .main-nav button').first.focus()
        assert sidebar.evaluate("el => getComputedStyle(el).position") == 'sticky'
        page.evaluate('window.scrollTo(0,Math.min(560,document.documentElement.scrollHeight-innerHeight))')
        page.evaluate(settle)
        expect(fold).to_have_js_property('open', True)
        assert abs(sidebar.bounding_box()['y'] - page.locator('#sharedHeader').bounding_box()['height']) <= 2
        y = page.evaluate('scrollY')
        assert y > 150
        trigger.press('Enter')
        expect(fold).to_have_js_property('open', False)
        trigger.press('Enter')
        expect(fold).to_have_js_property('open', True)
        page.evaluate(settle)
        assert abs(page.evaluate('scrollY') - y) <= 2
        report_body = content.bounding_box()
        assert 0 <= report_body['y'] < 160, report_body
        assert (report_body['y'] + report_body['height']) <= 650, report_body
        record('18-filter-top-open', fold, scroll=False)
        trigger.press('Escape')
        assert not fold.evaluate('el => el.open')
        assert abs(page.evaluate('scrollY') - y) <= 2

        check_report_keyboard_focus(page)

        scope = page.evaluate('JSON.stringify(window.referenceFilters.scope)')
        reset = fold.locator('.filter-reset')
        for scale in ('80','90','standard'):
            # At 80%, the compact report needs a shorter window to exercise pinning.
            page.set_viewport_size({'width':2600,'height':560 if scale == '80' else 650})
            appearance(mode='top', scale=scale)
            page.evaluate("scrollTo({top:0,behavior:'instant'})")
            report = page.locator('#s1 main')
            header = page.locator('#sharedHeader')
            brand = header.locator('.brand')
            page.evaluate(settle)
            original = [element.bounding_box() for element in (report, header, brand)]
            appearance(mode='side')
            expect(sidebar).to_have_css('--filter-at-side','1')
            page.evaluate(settle)
            for element, before in zip((report, header, brand), original):
                after = element.bounding_box()
                assert abs(after['x'] - before['x']) <= 2 and abs(after['width'] - before['width']) <= 2, (
                    scale, before, after
                )
            origin = sidebar.bounding_box()['y']
            # Measure against the real scroll position; a short document cannot
            # scroll past its available content even when a larger Y is requested.
            page.evaluate("y => scrollTo({top:y,behavior:'instant'})", max(560,origin+40))
            page.evaluate(settle)
            scrolled_y = page.evaluate('scrollY')
            expected_top = max(header.bounding_box()['height'], origin - scrolled_y)
            assert abs(header.bounding_box()['y']) <= 2
            sidebar_box = fold.bounding_box()
            report_box = page.locator('#s1 .title-row').bounding_box()
            assert abs(sidebar.bounding_box()['y']-expected_top) <= 2, (scale,origin,scrolled_y,expected_top)
            inset = fold.evaluate('''el => {
              const panel = el.closest('.report-filter');
              return parseFloat(getComputedStyle(panel).insetBlockStart) * panel.currentCSSZoom;
            }''')
            assert abs(sidebar_box['y']-expected_top-inset) <= 2, (scale,expected_top,inset,sidebar_box)
            assert sidebar_box['x'] + sidebar_box['width'] <= report_box['x'] + 2, (scale,sidebar_box,report_box)
            assert scrolled_y > origin + 2, ('Analytics should scroll past the header', scale,origin,scrolled_y)
            if scale == 'standard':
                record('18-filter-side', fold, scroll=False)
            # Enter the final action by keyboard from its preceding available
            # control. Both focus transitions must leave the document pinned.
            previous_button = content.locator('button:enabled:visible').nth(-2)
            previous_button.focus()
            expect(previous_button).to_be_focused()
            page.keyboard.press('Tab')
            expect(reset).to_be_focused()
            page.evaluate(settle)
            bounds = reset.bounding_box()
            body = content.bounding_box()
            visible_bottom = min(page.evaluate('innerHeight'), body['y']+body['height'])
            assert bounds['y'] >= body['y'] - 2 and bounds['y']+bounds['height'] <= visible_bottom + 2, (
                scale,bounds,body,visible_bottom,
                content.evaluate('el => ({scrollTop:el.scrollTop,scrollHeight:el.scrollHeight,clientHeight:el.clientHeight})')
            )
            assert abs(page.evaluate('scrollY')-scrolled_y) <= 2, (scale,scrolled_y,page.evaluate('scrollY'))
            assert page.evaluate('document.documentElement.scrollWidth <= document.documentElement.clientWidth + 1')
        page.set_viewport_size({'width':2160,'height':650})
        appearance(scale='standard')
        expect(sidebar).to_have_css('--filter-at-side','1')
        side_box = fold.bounding_box()
        report_box = page.locator('#s1 .title-row').bounding_box()
        assert side_box['x'] + side_box['width'] <= report_box['x'] + 2, (side_box,report_box)
        theme = page.locator('#appearanceTheme')
        initial_theme = theme.input_value()
        try:
            for color in ('light', 'dark'):
                theme.select_option(color, force=True)
                expect(page.locator('#refRoot')).to_have_attribute('data-theme', color)
                for width in (2160, 2600):
                    page.set_viewport_size({'width':width,'height':530})
                    page.evaluate(settle)
                    check_sidebar_shift_labels(page)
                    period = fold.locator('[data-period-selection]')
                    selection = period.input_value()
                    if selection.endswith(':single'):
                        period.select_option(selection.replace(':single', ':range'))
                    try:
                        check_sidebar_date_labels(page)
                    finally:
                        if selection.endswith(':single'):
                            period.select_option(selection)
                    record(f'18-filter-shifts-{color}-{width}', fold.locator('.filter-shift-group'))
        finally:
            theme.select_option(initial_theme, force=True)
        # The Figma widths exercise the current fallback: the wide report
        # leaves insufficient space at 2000 px for the minimum sidebar width.
        for width in (2000, 800, 720):
            page.set_viewport_size({'width':width,'height':650})
            page.evaluate(settle)
            assert not page.evaluate('window.referenceFilters.atSide()'), width
            assert page.evaluate('document.documentElement.scrollWidth <= document.documentElement.clientWidth + 1'), width
            if width != 720:
                record(f'18-filter-top-{width}', fold, scroll=False)
        assert placement.is_checked()
        assert page.evaluate('JSON.stringify(window.referenceFilters.scope)') == scope
    finally:
        appearance(mode=previous_placement, scale=previous_size)
        page.evaluate('window.scrollTo(0,0)')
        if fold.evaluate('el => el.open') != previous_open:
            (trigger if trigger.is_visible() else page.locator('#summaryFilters')).click()
        if settings_already_open:
            settings_button.click()


def check_report_keyboard_focus(page):
    """The sticky filter card must leave keyboard focus visible in the report."""
    page.set_viewport_size({'width': 720, 'height': 530})
    page.evaluate("scrollTo({top:0,behavior:'instant'})")
    fold = page.locator('#reportShell .filter-fold')
    trigger = fold.locator(':scope > summary')
    (trigger if trigger.is_visible() else page.locator('#summaryFilters')).click()
    expect(fold).to_have_js_property('open', True)
    sort_buttons = page.locator('#s1 .division-sort:visible')
    first, second = sort_buttons.nth(0), sort_buttons.nth(1)
    for start, destination, key in [(first, second, 'Tab'), (second, first, 'Shift+Tab')]:
        start.focus()
        destination.evaluate("""el => {
          const button = el.getBoundingClientRect();
          const filter = document.querySelector('#reportShell > .report-filter').getBoundingClientRect();
          scrollBy({top:button.top - (filter.top + filter.bottom - button.height) / 2,behavior:'instant'});
        }""")
        page.keyboard.press(key)
        expect(destination).to_be_focused()
        page.evaluate('() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)))')
        assert destination.evaluate("""el => {
          const box = el.getBoundingClientRect();
          return el.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
        }"""), (key, destination.bounding_box())
        expect(fold).to_have_js_property('open', True)
    trigger.press('Escape')
    expect(fold).to_have_js_property('open', False)


def check_sticky_table_header(page):
    """Verify that only the column labels stay pinned while scrolling."""
    result = page.evaluate("""() => {
      const host = document.createElement('div');
      host.className = 'sql-page-content';
      host.dataset.pageAxis = 'y';
      host.style.width = '340px';
      const dates = '01.01.2026 — 31.01.2026';
      const rows = Array.from({length:50}, (_, i) => ['Работа ' + (i + 1), String(i)]);
      window.unifiedUI.table(host, 'amount', dates, ['Работа','Показатель'], rows);
      const viewport = host.querySelector('.table-scroll');
      const table = viewport.querySelector('table');
      table.style.minWidth = '700px';
      const head = table.tHead, labels = head.rows[0], body = table.tBodies[0];
      document.body.append(host);
      try {
        const initialLeft = labels.cells[1].getBoundingClientRect().left;
        const initialBodyTop = body.rows[0].getBoundingClientRect().top;
        viewport.scrollTop = 100;
        viewport.scrollLeft = 70;
        const rect = head.getBoundingClientRect();
        return {
          vertical: Math.abs(rect.top - viewport.getBoundingClientRect().top) < 2 &&
            initialBodyTop - body.rows[0].getBoundingClientRect().top > 90,
          horizontal: initialLeft - labels.cells[1].getBoundingClientRect().left > 60 &&
            Math.abs(labels.cells[1].getBoundingClientRect().left - body.rows[0].cells[1].getBoundingClientRect().left) < 2,
          dates: head.rows.length === 1 && table.caption.textContent === dates,
        };
      } finally {
        host.remove();
      }
    }""")
    assert result == {'vertical': True, 'horizontal': True, 'dates': True}, result
