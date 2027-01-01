/* Windows split-tunnel application catalog and persisted selection. */
(function (root) {
  'use strict';

  function create(dependencies) {
    const state = dependencies.state;
    const invoke = dependencies.invoke;
    const document = dependencies.document || root.document;
    const uiText = dependencies.uiText;
    const showToast = dependencies.showToast;
    const applySettingsToUi = dependencies.applySettingsToUi;
    const toggleVpn = dependencies.toggleVpn;
    const SPLIT_RENDER_LIMIT = 300;

function splitAppsSelected() {
  const apps = state.settings?.splitTunnelingApps;
  return Array.isArray(apps) ? apps.filter(path => typeof path === 'string') : [];
}

function updateSplitTunnelSummary() {
  const summary = document.getElementById('split-tunnel-summary');
  if (!summary) return;
  const count = splitAppsSelected().length;
  summary.textContent = state.settings?.splitTunneling !== true
    ? uiText('Исключить приложения из VPN', 'Bypass VPN for selected apps')
    : count > 0
      ? uiText(`Включено · исключено ${count}`, `Enabled · ${count} excluded`)
      : uiText('Включено · выберите приложения', 'Enabled · choose apps');
}

function updateSplitPendingCard() {
  const card = document.getElementById('split-pending-card');
  card?.classList?.toggle('hidden', !(state.splitPending && state.vpnConnected));
}

function updateSplitToolbar() {
  const count = splitAppsSelected().length;
  const label = document.getElementById('split-count-label');
  if (label) label.textContent = uiText(`Исключено приложений: ${count}`, `Bypassed apps: ${count}`);
  document.getElementById('btn-split-reset')?.classList?.toggle('hidden', count === 0);
  document.getElementById('btn-split-clear-search')?.classList?.toggle('hidden', state.splitQuery === '');
}

function setSplitStatus(text) {
  const status = document.getElementById('split-status');
  if (!status) return;
  status.textContent = text;
  status.classList.toggle('hidden', !text);
}

function splitAppRow(app, selected) {
  const row = document.createElement('button');
  row.type = 'button';
  row.className = 'split-app-row' + (selected ? ' selected' : '');
  row.dataset.path = app.path;
  row.setAttribute('role', 'listitem');
  row.setAttribute('aria-pressed', selected ? 'true' : 'false');

  const badge = document.createElement('span');
  badge.className = 'split-app-badge';
  badge.setAttribute('aria-hidden', 'true');
  badge.textContent = (app.name.trim()[0] || '?').toUpperCase();

  const copy = document.createElement('span');
  copy.className = 'split-app-copy';
  const name = document.createElement('strong');
  name.textContent = app.name;
  const path = document.createElement('span');
  path.textContent = app.path;
  copy.append(name, path);

  const check = document.createElement('span');
  check.className = 'split-app-check';
  check.setAttribute('aria-hidden', 'true');

  row.append(badge, copy, check);
  return row;
}

function renderSplitApps() {
  const list = document.getElementById('split-app-list');
  if (!list) return;
  if (state.splitAppsLoading) {
    list.replaceChildren();
    setSplitStatus(uiText('Загружаем приложения…', 'Loading apps…'));
    return;
  }
  if (!state.splitAppsLoaded) {
    list.replaceChildren();
    setSplitStatus('');
    return;
  }
  const query = state.splitQuery.trim().toLowerCase();
  const selected = new Set(splitAppsSelected().map(path => path.toLowerCase()));
  const filtered = state.splitApps.filter(app => !query
    || app.name.toLowerCase().includes(query)
    || app.path.toLowerCase().includes(query));
  // Android lists excluded apps first, then alphabetically.
  filtered.sort((a, b) => {
    const aSelected = selected.has(a.path.toLowerCase());
    const bSelected = selected.has(b.path.toLowerCase());
    if (aSelected !== bSelected) return aSelected ? -1 : 1;
    return a.name.toLowerCase().localeCompare(b.name.toLowerCase());
  });
  const visible = filtered.slice(0, SPLIT_RENDER_LIMIT);
  const fragment = document.createDocumentFragment();
  for (const app of visible) {
    fragment.appendChild(splitAppRow(app, selected.has(app.path.toLowerCase())));
  }
  list.replaceChildren(fragment);
  setSplitStatus(filtered.length === 0
    ? uiText('Приложения не найдены', 'No matching apps found')
    : filtered.length > visible.length
      ? uiText(`Показаны первые ${visible.length}. Уточните поиск.`, `Showing the first ${visible.length}. Refine the search.`)
      : '');
}

// Toggling an app updates the rendered rows in place: rebuilding the list on
// every click would reset the scroll position inside the catalog.
function syncSplitRows() {
  const selected = new Set(splitAppsSelected().map(path => path.toLowerCase()));
  document.querySelectorAll?.('.split-app-row')?.forEach(row => {
    const active = selected.has(String(row.dataset?.path || '').toLowerCase());
    row.classList?.toggle?.('selected', active);
    row.setAttribute?.('aria-pressed', active ? 'true' : 'false');
  });
  updateSplitToolbar();
  updateSplitTunnelSummary();
  updateSplitPendingCard();
}

async function loadSplitApps() {
  renderSplitApps();
  updateSplitToolbar();
  updateSplitPendingCard();
  if (state.splitAppsLoaded || state.splitAppsLoading) return;
  state.splitAppsLoading = true;
  renderSplitApps();
  try {
    const apps = await invoke('list_installed_apps');
    state.splitApps = (Array.isArray(apps) ? apps : [])
      .filter(app => app && typeof app.path === 'string' && app.path.toLowerCase().endsWith('.exe'))
      .map(app => ({ name: String(app.name || app.path), path: app.path }));
    state.splitAppsLoaded = true;
  } catch (err) {
    state.splitApps = [];
    state.splitAppsLoaded = true;
    showToast(typeof err === 'string' ? err : 'Не удалось прочитать список приложений.', true);
  } finally {
    state.splitAppsLoading = false;
    renderSplitApps();
    updateSplitToolbar();
  }
}

// Two quick taps can otherwise race: the earlier request can land after the
// newer one and overwrite the list. Writes are serialized in tap order.
let splitSaveQueue = Promise.resolve();

async function writeSplitApps(nextPaths) {
  try {
    await invoke('save_setting', { key: 'splitTunnelingApps', value: nextPaths });
    if (state.settings.splitTunneling === true && nextPaths.length > 0) {
      await invoke('save_setting', { key: 'splitTunneling', value: true });
    }
  } catch (err) {
    showToast(typeof err === 'string' ? err : uiText('Не удалось сохранить список приложений.',
      'Could not save the app list.'), true);
    // Re-read the authoritative list instead of guessing which write failed.
    try {
      const saved = await invoke('get_settings');
      if (saved && Array.isArray(saved.splitTunnelingApps)) {
        state.settings.splitTunnelingApps = saved.splitTunnelingApps;
        state.settings.splitTunneling = saved.splitTunneling === true;
        applySettingsToUi();
        syncSplitRows();
      }
    } catch (_) { /* keep the optimistic list when the settings cannot be read */ }
  }
}

function persistSplitApps(nextPaths) {
  const enable = nextPaths.length > 0 && state.settings.splitTunneling !== true;
  state.settings.splitTunnelingApps = nextPaths;
  if (enable) state.settings.splitTunneling = true;
  // A running tunnel keeps its loaded routing table until it reconnects.
  state.splitPending = state.vpnConnected;
  applySettingsToUi();
  syncSplitRows();
  splitSaveQueue = splitSaveQueue.then(() => writeSplitApps(nextPaths));
}

function toggleSplitApp(path) {
  const current = splitAppsSelected();
  const exists = current.some(entry => entry.toLowerCase() === path.toLowerCase());
  persistSplitApps(exists
    ? current.filter(entry => entry.toLowerCase() !== path.toLowerCase())
    : [...current, path]);
}

async function setSplitTunnelEnabled(enabled) {
  const previous = state.settings.splitTunneling === true;
  state.settings.splitTunneling = enabled;
  applySettingsToUi();
  try {
    await invoke('save_setting', { key: 'splitTunneling', value: enabled });
  } catch (err) {
    state.settings.splitTunneling = previous;
    applySettingsToUi();
    showToast(typeof err === 'string' ? err : uiText('Не удалось сохранить настройку.',
      'Could not save this setting.'), true);
    return;
  }
  if (state.vpnConnected) {
    state.splitPending = true;
    updateSplitPendingCard();
  }
  updateSplitTunnelSummary();
}

async function reconnectForSplitTunnel() {
  state.splitPending = false;
  updateSplitPendingCard();
  if (!state.vpnConnected || state.connectionBusy) return;
  await toggleVpn();
  if (!state.vpnConnected) await toggleVpn();
}

    return Object.freeze({
      splitAppsSelected,
      updateSplitTunnelSummary,
      updateSplitPendingCard,
      updateSplitToolbar,
      setSplitStatus,
      splitAppRow,
      renderSplitApps,
      syncSplitRows,
      loadSplitApps,
      writeSplitApps,
      persistSplitApps,
      toggleSplitApp,
      setSplitTunnelEnabled,
      reconnectForSplitTunnel
    });
  }

  root.ByMeVPNSplitTunnelController = Object.freeze({ create });
})(window);
