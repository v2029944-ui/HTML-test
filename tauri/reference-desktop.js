/* Navigation between the report screens and desktop SQL tools. */
(function () {
  'use strict';
  const byId = id => document.getElementById(id);
  const sections = {
    chartPanel: 'Динамика', structurePanel: 'Состав работ', comparison: 'Сравнение',
    usualPanel: 'Отклонения', regularityPanel: 'Частота',
    overviewPanel: 'Итоги и рейтинги', changes: 'Соседние периоды',
    upload: 'Отчёты', groups: 'Группы работ', databases: 'Базы данных', storage: 'Настройки'
  };
  const management = ['upload', 'groups', 'databases', 'storage'];
  // Keep the legacy route keys for transitions, but do not duplicate the
  // main summary and adjacent-history tools among the five detail tabs.
  const analyticsTabs = ['chartPanel','structurePanel','comparison','usualPanel','regularityPanel'];
  let active = 's1', panel = '', analyticsTab = 'chartPanel', panelOpener = null, dialogOpener = null;
  let panelChange = 0;
  let returnPanel = null, settingsReturn = null;
  function button(text, action) {
    const result = document.createElement('button');
    result.type = 'button';
    result.textContent = text;
    result.addEventListener('click', () => action(result));
    return result;
  }

  function appearanceChoices(id, title, captions) {
    const select = byId(id), field = document.createElement('fieldset');
    const legend = document.createElement('legend');
    const choices = document.createElement('div');
    legend.textContent = title;
    field.className = 'appearance-choices';
    choices.className = 'appearance-choice-buttons';
    field.append(legend, choices);
    const inputs = [];
    for (const option of select.options) {
      const label = document.createElement('label'), input = document.createElement('input');
      input.type = 'radio';
      input.name = id + 'Choice';
      input.value = option.value;
      const caption = document.createElement('span');
      caption.textContent = captions[option.value] || option.textContent;
      input.addEventListener('change', () => {
        select.value = input.value;
        select.dispatchEvent(new Event('change', {bubbles:true}));
      });
      label.append(input, caption);
      choices.append(label);
      inputs.push(input);
    }
    const original = select.closest('label');
    original.hidden = true;
    original.after(field);
    return () => { for (const input of inputs) input.checked = input.value === select.value; };
  }

  function dialog(title, anchor) {
    const sheet = byId('sheet'), body = byId('dialogBody');
    const heading = document.createElement('h2');
    heading.id = 'refDialogTitle';
    heading.textContent = title;
    body.replaceChildren(heading);
    sheet.querySelector('form .filter-apply')?.remove();
    sheet.setAttribute('aria-labelledby', heading.id);
    if (!sheet.open) {
      dialogOpener = anchor || document.activeElement;
      sheet.showModal();
    }
    return body;
  }

  function setDialogApply(action) {
    action.classList.add('filter-apply');
    byId('sheet').querySelector('form').append(action);
  }

  function disclosures() {
    const inline = active === 's1' && analyticsTabs.includes(panel);
    byId('refRoot').toggleAttribute('data-summary-analytics', inline);
    byId('refRoot').toggleAttribute('data-tools-open', Boolean(panel) && !inline);
    byId('refRoot').toggleAttribute('data-management-open', management.includes(panel));
    byId('refSettings').setAttribute('aria-expanded', String(Boolean(settingsReturn)));
    const nav = byId('sharedHeader').querySelectorAll('.main-nav button');
    for (const [index, tab] of nav.entries()) {
      if (!settingsReturn && !management.includes(panel) && active === ['s1','s2'][index]) tab.setAttribute('aria-current', 'page');
      else tab.removeAttribute('aria-current');
    }
  }

  function restoreScroll(y) {
    const change = panelChange;
    requestAnimationFrame(() => requestAnimationFrame(() => {
      if (change === panelChange) window.scrollTo(0, y);
    }));
  }

  function closePanel(restoreFocus = true) {
    window.unifiedReports?.closeReportRows?.(false);
    if (settingsReturn) {
      const previous = settingsReturn;
      settingsReturn = null;
      delete byId('refRoot').dataset.settingsPage;
      if (restoreFocus) {
        if (previous.panel) openPanel(previous.panel, null, false);
        else closePanel(false);
        returnPanel = previous.returnPanel;
        panelOpener = previous.panelOpener;
        if (previous.opener?.isConnected) previous.opener.focus({preventScroll:true});
        restoreScroll(previous.scrollY);
        return;
      }
    }
    if (!panel) return;
    if (restoreFocus && returnPanel) {
      const previous = returnPanel;
      returnPanel = null;
      openPanel(previous.key);
      if (previous.opener.isConnected) previous.opener.focus({preventScroll:true});
      restoreScroll(previous.scrollY);
      return;
    }
    returnPanel = null;
    window.referenceDetail.hide();
    ++panelChange;
    panel = '';
    byId('toolsPage').hidden = true;
    byId('toolsPage').style.removeProperty('min-block-size');
    delete byId('refNative').dataset.panel;
    disclosures();
    if (restoreFocus && active === 's1') openPanel(analyticsTab, null, false);
    if (restoreFocus && panelOpener?.isConnected) panelOpener.focus({preventScroll: true});
  }

  function openPanel(key, opener, moveFocus = true) {
    if (!Object.hasOwn(sections, key)) return;
    if(panel==='upload')window.unifiedReports?.closeReportRows?.(false);
    const tools = byId('toolsPage'), nav = tools.querySelector('.tool-tabs');
    ++panelChange;
    if (byId('sheet').open) byId('sheet').close();
    const openingSettings = key === 'storage' && !settingsReturn;
    if (openingSettings) {
      settingsReturn = {panel, returnPanel, panelOpener, opener:opener || byId('refSettings'), scrollY:window.scrollY};
      byId('refRoot').dataset.settingsPage = 'true';
      returnPanel = null;
    } else if (opener && !settingsReturn) {
      returnPanel = panel && tools.contains(opener) ? {key: panel, opener, scrollY: window.scrollY} : null;
      if (!returnPanel) panelOpener = opener;
      if (!window.referenceFilters.atSide()) window.referenceFilters.closeFilters();
    }
    panel = key;
    if (analyticsTabs.includes(key)) analyticsTab = key;
    const back = byId('backBtn');
    back.hidden = analyticsTabs.includes(key);
    const returnTitle = settingsReturn && (sections[settingsReturn.panel] || (active === 's1' ? 'Сводка' : 'Анализ изменений'));
    back.textContent = key === 'changes' ? '← К анализу изменений' :
      settingsReturn?.panel && analyticsTabs.includes(settingsReturn.panel) ? '← К анализу' :
      returnPanel || settingsReturn?.panel ? 'Назад' : active === 's1' ? 'К сводке' : 'К анализу изменений';
    if (returnTitle) back.setAttribute('aria-label', 'Вернуться в раздел «' + returnTitle + '»');
    else back.removeAttribute('aria-label');
    tools.hidden = false;
    byId('refNative').dataset.panel = key;
    const manage = management.includes(key);
    tools.dataset.kind = manage ? 'management' : 'analytics';
    const allowed = manage ? management : analyticsTabs;
    if (nav.firstElementChild?.dataset.section !== allowed[0]) {
      nav.replaceChildren(...allowed.map(item => {
        const tab = button(sections[item], () => openPanel(item));
        tab.dataset.section = item;
        return tab;
      }));
    }
    for (const tab of nav.children) tab.setAttribute('aria-pressed', String(tab.dataset.section === key));
    nav.hidden = key === 'changes' || key === 'overviewPanel';
    const title = byId('toolsTitle');
    const inline = active === 's1' && analyticsTabs.includes(key);
    if (manage || analyticsTabs.includes(key)) {
      title.setAttribute('role', 'heading');
      title.setAttribute('aria-level', inline ? '2' : '1');
    } else {
      title.removeAttribute('role');
      title.removeAttribute('aria-level');
    }
    title.textContent = inline ? 'Подробная аналитика' :
      manage ? sections[key] :
      key === 'changes' ? 'История соседних периодов' :
      key === 'overviewPanel' ? 'Сводка' :
      byId(key)?.querySelector('h2')?.textContent || sections[key];
    window.unifiedUI.activate(manage || key === 'changes' ? key : 'dashboard');
    window.referenceDetail.show(key);
    if (!manage) window.referenceFilters.syncDetails();
    disclosures();
    const focus = (opener || openingSettings) ? title : (nav.querySelector('[aria-pressed=true]') || title);
    if (moveFocus) focus.focus({preventScroll:true});
    if (openingSettings || opener) window.scrollTo(0, 0);
  }

  function navigate(id) {
    if (id !== 's1' && id !== 's2') return;
    if (panel && (settingsReturn || id !== 's1' || active !== 's1' || !analyticsTabs.includes(panel))) closePanel(false);
    active = id;
    byId('s1').hidden = id !== 's1';
    byId('s2').hidden = id !== 's2';
    disclosures();
    if (active === 's1' && !panel) openPanel(analyticsTab, null, false);
    window.referenceResults.setScreen(active);
    window.scrollTo(0, 0);
  }

  function init() {
    const root = byId('refRoot'), tools = byId('toolsPage');
    window.sqlRowScroll.observeTables(root);
    // A short tab, or an empty calendar while its SQL request is pending,
    // otherwise shortens the document and clamps the user's scroll position.
    tools.addEventListener('click', event => {
      if (!event.target.closest('.tool-tabs button, #unifiedUploadNav button, #calendarPrev, #calendarNext, #referenceReportYear, #reportCalendar button, #calendarDetails button')) return;
      const rect = tools.getBoundingClientRect();
      const scale = rect.height / tools.offsetHeight;
      if (scale > 0) tools.style.minBlockSize = Math.ceil(Math.max(0, innerHeight - rect.top) / scale) + 'px';
    }, true);
    document.addEventListener('keydown', event => {
      if (!(event.ctrlKey || event.metaKey) || event.code !== 'KeyP' || event.shiftKey || event.altKey ||
          byId(active).hidden || byId('sheet').open || document.querySelector('dialog[open]') ||
          (panel && !root.hasAttribute('data-summary-analytics'))) return;
      event.preventDefault();
      byId(active).querySelector('[data-print-report]')?.click();
    });
    const native = byId('refNative');
    let plotWidth = 0;
    new ResizeObserver(([entry]) => {
      const width = entry.contentRect.width;
      if (width > 0 && width !== plotWidth) window.unifiedOriginal.redrawCharts(native,true);
      plotWidth = width;
    }).observe(native);
    const sheet = byId('sheet'), header = byId('sharedHeader');
    const historyOrganizations = byId('changesOrganizations');
    const reportFilter = byId('reportShell').querySelector(':scope > .report-filter');
    let historyPopupFrame = 0;
    function checkHistoryPopupVisibility() {
      if (panel !== 'changes' || historyPopupFrame || !historyOrganizations.querySelector('details[open]')) return;
      historyPopupFrame = requestAnimationFrame(() => {
        historyPopupFrame = 0;
        if (panel !== 'changes') return;
        // A scope change can replace the disclosure while a frame is pending.
        const dropdown = historyOrganizations.querySelector(':scope > details.multi-dropdown[open]');
        const menu = dropdown?.querySelector(':scope > .multi-menu');
        if (!menu || getComputedStyle(menu).position !== 'absolute') return;
        const owner = dropdown.querySelector(':scope > summary').getBoundingClientRect();
        const left = Math.max(owner.left, 0), right = Math.min(owner.right, document.documentElement.clientWidth);
        const top = Math.max(owner.top, header.getBoundingClientRect().bottom), bottom = Math.min(owner.bottom, innerHeight);
        if (left < right && top < bottom) {
          const filter = reportFilter.getBoundingClientRect();
          // The sidebar only covers the portion of the owner inside its own bounds.
          if (filter.left > left || filter.right < right || filter.top > top || filter.bottom < bottom) return;
        }
        const hadFocus = dropdown.contains(document.activeElement);
        dropdown.open = false;
        if (hadFocus) header.querySelector('.main-nav [aria-current="page"]')?.focus({preventScroll:true});
      });
    }
    window.addEventListener('scroll', checkHistoryPopupVisibility, {passive:true});
    window.addEventListener('resize', checkHistoryPopupVisibility);
    // Visibility, native modality and focus are owned by HTMLDialogElement.
    sheet.addEventListener('close', () => {
      if (!sheet.open && dialogOpener?.isConnected && dialogOpener.getClientRects().length) dialogOpener.focus({preventScroll:true});
    });
    header.querySelectorAll('.main-nav button').forEach((tab, i) =>
      tab.addEventListener('click', () => navigate(i ? 's2' : 's1')));
    byId('refImport').addEventListener('click', event => openPanel('upload', event.currentTarget));
    const summaryLayout = byId('summaryLayout');
    byId('summaryFilters').addEventListener('click', () => window.referenceFilters.openFilters());
    summaryLayout.addEventListener('click', () => {
      const full = summaryLayout.getAttribute('aria-pressed') !== 'true';
      summaryLayout.setAttribute('aria-pressed', String(full));
      summaryLayout.textContent = full ? 'Компактная сводка' : 'К полной сводке';
      byId('s1').toggleAttribute('data-full-summary', full);
    });
    byId('refSettings').addEventListener('click', event => settingsReturn ? closePanel() : openPanel('storage', event.currentTarget));
    byId('referenceAdjacentHistory')?.addEventListener('click', event => openPanel('changes', event.currentTarget));
    byId('backBtn').addEventListener('click', () => {
      if(!window.unifiedReports?.closeReportRows?.())closePanel();
    });
    root.addEventListener('keydown', event => {
      // Let the browser dismiss only the active select picker.
      if (event.key === 'Escape' && CSS.supports('selector(select:open)') && event.target.closest('select:open')) event.stopPropagation();
    }, true);
    document.addEventListener('keydown', event => {
      if (event.key !== 'Escape' || event.defaultPrevented || document.querySelector('dialog:modal')) return;
      if(panel==='upload'&&window.unifiedReports?.closeReportRows?.()){
        event.preventDefault();return;
      }
      const disclosure = event.target.closest?.('details[open]');
      if (disclosure && root.contains(disclosure) && disclosure.id !== 'advancedAnalytics') {
        if (disclosure.matches('.filter-fold')) {
          window.referenceFilters.closeFilters(true);
        } else {
          disclosure.open = false;
          disclosure.querySelector(':scope > summary')?.focus({preventScroll:true});
        }
        event.preventDefault();
      } else if (panel && tools.contains(event.target) &&
          (!analyticsTabs.includes(panel) || (!root.hasAttribute('data-summary-analytics') && event.target === byId('toolsTitle')))) {
        closePanel();
        event.preventDefault();
      }
    });

    const notices=document.createElement('div');
    notices.className='desktop-notices';
    notices.append(byId('flash'),byId('appActivity'));
    header.after(notices);
    const currentStatus = byId('unifiedIndexStatus'), status = header.querySelector('.source-state');
    status.addEventListener('click', () => openPanel('databases', status));
    function statusChanged() {
      const full = currentStatus.firstElementChild.textContent;
      status.title = full + ' · Открыть базы данных';
      status.setAttribute('aria-label', status.title);
      status.firstElementChild.textContent = full.replace(/^(Общая|Локальная) база SQLite\. Отчётов: (\d+)$/, (_, mode, count) => {
        const form = new Intl.PluralRules('ru').select(Number(count));
        return (mode === 'Общая' ? 'Общая' : 'Личная') + ' · ' + count + ' ' +
          ({one:'отчёт',few:'отчёта',many:'отчётов',other:'отчёта'}[form]);
      });
      const failed = !window.unifiedUI.snapshot && !currentStatus.lastElementChild.hidden;
      statusAction.hidden = currentStatus.children[1].hidden && !failed;
      statusAction.textContent = failed ? 'Повторить' : 'Остановить';
      statusAction.onclick = () => currentStatus.children[failed ? 2 : 1].click();
    }
    const statusAction = document.createElement('button');
    statusAction.type = 'button';
    statusAction.className = 'btn';
    status.after(statusAction);
    new MutationObserver(statusChanged).observe(currentStatus, {childList:true,subtree:true,attributes:true});
    statusChanged();

    const syncTheme = appearanceChoices('appearanceTheme','Тема',{system:'Как в системе'});
    const syncSize = appearanceChoices('appearanceSize','Масштаб интерфейса',{});
    if (CSS.supports('appearance','base-select')) {
      const palette = byId('appearancePalette');
      const face = document.createElement('button');
      face.type = 'button';
      face.append(document.createElement('selectedcontent'));
      palette.prepend(face);
      for (const option of palette.options) {
        const label = document.createElement('span');
        label.textContent = option.textContent;
        const colors = document.createElement('span');
        colors.className = 'palette-colors';
        colors.dataset.sample = option.value;
        colors.setAttribute('aria-hidden','true');
        colors.append(...Array.from({length:3}, () => document.createElement('i')));
        option.replaceChildren(label, colors);
      }
    }
    const forcedColors = window.matchMedia('(forced-colors: active)');
    let captionKey;
    const syncAppearance = () => {
      syncTheme();
      syncSize();
      for (const name of ['theme','palette','design','uiSize']) root.dataset[name] = document.documentElement.dataset[name];
      // Read the final color token while the WebView animates its background.
      const fill = getComputedStyle(header.querySelector('.app-header')).getPropertyValue('--window-caption-background').trim();
      const rgb = /^#[0-9a-f]{6}$/i.test(fill) ? fill.slice(1).match(/../g).map(channel => parseInt(channel, 16)) : undefined;
      const background = forcedColors.matches ? null : rgb;
      if (background === undefined) return;
      const dark = background !== null && root.dataset.theme === 'dark';
      const key = JSON.stringify([background, dark]);
      if (key === captionKey) return;
      captionKey = key;
      window.__TAURI__.core.invoke('set_window_caption', {background, dark}).catch(error => {
        if (captionKey === key) captionKey = undefined;
        console.warn('Не удалось применить цвет заголовка окна', error);
      });
    };
    new MutationObserver(syncAppearance).observe(document.documentElement, {attributes:true,attributeFilter:['data-theme','data-palette','data-design','data-ui-size']});
    forcedColors.addEventListener('change', syncAppearance);
    syncAppearance();
    window.referenceDetail.init();
    window.referenceResults.init();
    window.referenceFilters.init();
    navigate('s1');
  }

  window.referenceDesktop = Object.freeze({init, dialog, setDialogApply, openPanel, navigate});
})();
