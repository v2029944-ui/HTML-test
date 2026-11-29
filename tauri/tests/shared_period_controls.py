"""Drive the shared period disclosure from a detail tab."""
from reference_data_smoke import apply_filter_edits, choose_calendar_date, select_filter_period


def common_filters(page):
    fold = page.locator('#reportShell .filter-fold')
    if not fold.evaluate('node => node.open'):
        trigger = fold.locator(':scope > summary')
        if not trigger.is_visible():
            trigger = page.locator('#summaryFilters')
        trigger.click()
    return fold


def common_period(page, unit, start, end=None, base=None, source='daily'):
    fold = common_filters(page)
    select_filter_period(fold, unit, 'range' if end else 'single')
    if fold.locator('#referenceSource').input_value() != source:
        fold.locator('#referenceSource').select_option(source)
    choose_calendar_date(page, fold.locator('[data-date="start"]'), start)
    if end:
        choose_calendar_date(page, fold.locator('[data-date="end"]'), end)
    if base:
        if base[0].isdigit():
            choose_calendar_date(page, fold.locator('[data-base-start]'), base)
        else:
            fold.locator('#sum-base').select_option(base)
    apply_filter_edits(page)
    if fold.evaluate('node => node.open') and not page.evaluate('window.referenceFilters.atSide()'):
        fold.locator(':scope > summary').click()
