"""Capture viewport anchoring around the focused adjacent-period history controls."""
import json
from contextlib import contextmanager

from playwright.sync_api import expect

from reference_smoke import restore_viewport


TRACK_HISTORY = """async ({control, offset}) => {
  const scroller = document.scrollingElement;
  const target = document.getElementById(control);
  const options = document.getElementById('changesMoreOptions');
  const panel = document.getElementById('changes');
  const summary = document.getElementById('changesSummary');
  const results = document.getElementById('changesResults');
  const frames = [];
  target.focus({preventScroll:true});
  window.scrollTo(0, scroller.scrollHeight - scroller.clientHeight - offset);
  await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  const start = performance.now();
  let animation;
  function measure() {
    const box = target.getBoundingClientRect();
    const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
    frames.push({
      ms:Math.round(performance.now() - start), scrollTop:scroller.scrollTop,
      scrollHeight:scroller.scrollHeight, clientHeight:scroller.clientHeight,
      panelTop:panel.getBoundingClientRect().top, optionsTop:options.getBoundingClientRect().top,
      summaryTop:summary.getBoundingClientRect().top, controlTop:box.top,
      visible:target.contains(hit), focused:document.activeElement === target,
      rows:results.querySelectorAll('tbody tr').length, empty:panel.dataset.empty ?? null,
    });
  }
  function step() { measure(); animation = requestAnimationFrame(step); }
  step();
  window.finishHistoryTrace = () => {
    cancelAnimationFrame(animation);
    delete window.finishHistoryTrace;
    measure();
    return frames;
  };
}"""


@contextmanager
def history_scroll_evidence(page, directory, label):
    native = page.evaluate('({width:innerWidth,height:innerHeight})')
    viewport = page.viewport_size
    theme = page.locator('#appearanceTheme')
    scale = page.locator('#appearanceSize')
    original_theme, original_scale = theme.input_value(), scale.input_value()
    evidence = {'reports': page.evaluate('unifiedUI.snapshot.reports'), 'cases': {}}
    try:
        scale.select_option('standard', force=True)
        yield evidence['cases']
    finally:
        (directory / f'reference-history-scroll-{label}.json').write_text(
            json.dumps(evidence, ensure_ascii=False, indent=2), encoding='utf-8')
        theme.select_option(original_theme, force=True)
        scale.select_option(original_scale, force=True)
        restore_viewport(page, viewport, native)


def _capture(page, cases, name, control, offset, action, row_count):
    result = page.locator('#changesResults')
    page.evaluate(TRACK_HISTORY, {'control': control, 'offset': offset})
    try:
        action()
        expect(result.locator('tbody tr')).to_have_count(row_count)
        expect(result).not_to_have_attribute('aria-busy', 'true')
        page.evaluate('() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))')
    finally:
        frames = page.evaluate('finishHistoryTrace()')
        cases[name] = frames

    first, last = frames[0], frames[-1]
    limit = max(0, first['scrollHeight'] - first['clientHeight'] - offset)
    assert abs(first['scrollTop'] - limit) <= 1, (name, first)
    assert all(frame['visible'] and frame['focused'] for frame in frames), (name, frames)
    assert abs(first['controlTop'] - last['controlTop']) <= 2, (name, first, last)


def check_history_scroll(page, cases, state):
    options = page.locator('#changesMoreOptions')
    if not options.evaluate('node => node.open'):
        options.locator(':scope > summary').click()
    mode = page.locator('#changesMode')
    search = page.locator('#changesSearch')
    rows = page.locator('#changesResults tbody tr')
    empty = page.locator('[data-detail-empty="changes"]')
    populated = state == 'populated'

    for width, height in ((1016, 574), (1440, 710)):
        for theme in ('light', 'dark'):
            page.set_viewport_size({'width': width, 'height': height})
            page.locator('#appearanceTheme').select_option(theme, force=True)
            expect(page.locator('#refRoot')).to_have_attribute('data-theme', theme)
            prefix = f'{state}-{width}-{theme}'
            for offset in (0, 60):
                mode.select_option('strong')
                expect(rows).to_have_count(0)
                expect(empty).to_be_visible()
                _capture(page, cases, f'{prefix}-{offset}-all', 'changesMode', offset,
                         lambda: mode.select_option('all'), 24 if populated else 0)
                _capture(page, cases, f'{prefix}-{offset}-strong', 'changesMode', offset,
                         lambda: mode.select_option('strong'), 0)

    mode.press('Tab')
    expect(search).to_be_focused()
    page.keyboard.press('Tab')
    expect(page.locator('#changesSort')).to_be_focused()
    if not populated:
        expect(empty.get_by_role('button', name='Изменить диапазон')).to_be_enabled()
        expect(empty.get_by_role('button', name='Проверить отчёты')).to_be_enabled()
        return

    # Exercise two rendered result sets as well as the empty-to-table transition.
    mode.select_option('all')
    expect(rows).to_have_count(24)
    item = rows.first.locator('.service-link')
    expect(item).to_be_enabled()
    name = item.inner_text().strip()
    search.fill(name)
    expect(rows).not_to_have_count(24)
    expect(rows.first).to_be_visible()
    subset = rows.count()
    assert 0 < subset < 24
    for offset in (0, 60):
        _capture(page, cases, f'populated-search-{offset}-clear', 'changesSearch', offset,
                 lambda: search.fill(''), 24)
        _capture(page, cases, f'populated-search-{offset}-filter', 'changesSearch', offset,
                 lambda: search.fill(name), subset)
    search.fill('')
    expect(rows).to_have_count(24)
    scroll_top, mid = page.evaluate('() => [scrollY, innerHeight / 2]')
    page.mouse.move(2, mid)
    page.mouse.wheel(0, -120)
    page.wait_for_function('before => scrollY < before', arg=scroll_top)
    expect(search).to_be_focused()
