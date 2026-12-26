'use strict';

// Payment & Trial
const TRIAL_ACTION_IDS = [
  'btn-home-activate-trial',
  'btn-no-plan-trial',
  'btn-account-trial',
  'btn-trial-activate',
  'btn-pricing-activate-trial',
  'btn-paywall-trial'
];

function setTrialPending(pending) {
  state.trialBusy = pending;
  for (const id of TRIAL_ACTION_IDS) {
    const button = document.getElementById(id);
    if (button) {
      button.disabled = pending;
      button.setAttribute('aria-busy', String(pending));
    }
  }
  updateNoPlanPresentation();
  updateTrialScreen();
  updateVpnUi();
}

function trialActivationMessage(error) {
  const raw = String(typeof error === 'string' ? error : error?.message || '');
  // Match Android's AccountActionErrorMessages: explain recoverable cases
  // without dumping raw backend payloads or untranslated internal errors.
  if (/\(HTTP 401\)|\[UNAUTHORIZED\]|Сначала войдите/i.test(raw)) {
    return uiText('Сеанс завершился. Войдите заново и повторите попытку.',
      'Your session expired. Sign in again and retry.');
  }
  if (/\(HTTP 409\)/.test(raw)) {
    return uiText('Пробный период уже использован или активирован. Обновите аккаунт.',
      'Your trial was already used or activated. Refresh your account status.');
  }
  if (/\(HTTP 422\)/.test(raw)) {
    return uiText('Не удалось подтвердить устройство. Перезапустите приложение.',
      'This device could not be verified. Restart the app.');
  }
  if (/\(HTTP 5\d\d\)/.test(raw)) {
    return uiText('Сервис пробного доступа временно недоступен. Повторите позже.',
      'The trial service is temporarily unavailable. Try again later.');
  }
  if (/связаться|подключени|NETWORK_ERROR|fetch|network|timeout/i.test(raw)) {
    return uiText('Не удалось связаться с сервером. Проверьте интернет.',
      'Could not reach the server. Check your internet connection.');
  }
  return uiText('Не удалось активировать пробный период. Повторите попытку.',
    'Could not activate your free trial. Please try again.');
}

async function handleActivateTrial() {
  // Android V2 parity: never issue multiple trial activations for one user.
  if (state.trialBusy) return;
  if (!state.user?.id) {
    showToast(uiText('Войдите в аккаунт для активации пробного периода.', 'Sign in to activate your free trial.'), true);
    return;
  }
  const epoch = state.sessionEpoch;
  const accountId = String(state.user.id);
  const sameAccount = () => state.sessionEpoch === epoch &&
    String(state.user?.id ?? '') === accountId;
  state.trialError = '';
  setTrialPending(true);
  try {
    // Eligibility can change after login or another device's activation.
    // Match Android: refresh the account first and fail closed on unknown state.
    const snapshot = await invoke('account_snapshot');
    if (!sameAccount()) return;
    if (!snapshot?.subscription) {
      throw new Error(uiText(
        'Не удалось проверить право на пробный период.',
        'Could not verify free-trial eligibility.'
      ));
    }
    setSubscription(snapshot.subscription);
    updateSubscriptionUi();
    updateVpnUi();
    const freshSub = state.subscription;
    const hasActiveAccess = ['active', 'trial', 'grace'].includes(freshSub.status);
    if (freshSub.status === 'unknown' || hasActiveAccess || freshSub.trial_available !== true) {
      showToast(freshSub.status === 'unknown'
        ? uiText('Не удалось проверить пробный доступ. Повторите позже.',
          'Could not verify free-trial eligibility. Try again later.')
        : uiText('Пробный период сейчас недоступен для аккаунта.',
          'A free trial is not currently available for this account.'), true);
      return;
    }
    const res = await invoke('activate_trial');
    // A successful backend response for a previous signed-in identity must
    // never overwrite a newly signed-in account after an async race.
    if (!sameAccount()) return;
    if (!res || !['active', 'trial', 'grace'].includes(res.status)) {
      throw new Error(uiText(
        'Сервер не подтвердил активацию пробного периода.',
        'The server did not confirm free-trial activation.'
      ));
    }
    setSubscription(res);
    updateSubscriptionUi();
    updateVpnUi();
    closeModal('modal-paywall');
    switchTab('tab-home');
    state.trialPreparing = true;
    updateVpnUi();
    let serversReady = false;
    for (let attempt = 0; attempt < 2; attempt += 1) {
      if (!sameAccount()) return;
      serversReady = await loadAvailableServers();
      if (serversReady || attempt === 1) break;
      await new Promise(resolve => setTimeout(resolve, 750));
    }
    if (!sameAccount()) return;
    state.trialPreparing = false;
    document.getElementById('trial-success-servers-pending')?.classList.toggle('hidden', serversReady);
    openModal('modal-trial-success');
  } catch (err) {
    if (!sameAccount()) return;
    state.trialError = trialActivationMessage(err);
    updateNoPlanPresentation();
    if (state.currentTab !== 'tab-home') showToast(state.trialError, true);
  } finally {
    state.trialPreparing = false;
    setTrialPending(false);
  }
}

async function handlePayYooKassa() {
  if (state.paymentBusy) return;
  if (!state.catalogReady) {
    showToast('Тарифы сейчас недоступны. Повторите загрузку позже.', true);
    return;
  }
  const plan = state.selectedPlanCode || 'month';
  const devices = state.selectedDevicesCount || 2;
  const selected = PRICING_MATRIX[devices]?.[plan];
  if (!state.availableDeviceCounts.includes(devices) ||
      !selected?.planCode || selected.purchaseEnabled !== true ||
      !Number.isSafeInteger(selected.price) || !Number.isSafeInteger(selected.days)) {
    showToast('Выбранный тариф недоступен для оплаты. Обновите список.', true);
    return;
  }
  const epoch = state.sessionEpoch;
  state.paymentBusy = true;
  updatePricingMatrixUi();
  try {
    // Resume the exact server invoice after a Windows restart. Windows
    // Credential Manager stores the invoice under the signed-in user.
    const recovered = await invoke('get_pending_payment');
    if (epoch !== state.sessionEpoch) return;
    if (recovered?.plan_code === selected.planCode &&
        recovered?.devices === devices &&
        recovered?.invoice_id && recovered?.payment_url && recovered?.request_id) {
      state.pendingCheckout = {
        planCode: selected.planCode, devices,
        accountId: String(state.user?.id),
        requestId: recovered.request_id,
        invoiceId: recovered.invoice_id,
        paymentUrl: recovered.payment_url
      };
    }
    const matches = state.pendingCheckout?.planCode === selected.planCode &&
      state.pendingCheckout?.devices === devices &&
      state.pendingCheckout?.accountId === String(state.user?.id);
    if (!matches) {
      const random = window.crypto?.randomUUID?.() ||
        Date.now() + '_' + Math.random().toString(36).slice(2);
      state.pendingCheckout = {
        planCode: selected.planCode, devices,
        accountId: String(state.user?.id), requestId: 'checkout_' + random,
        invoiceId: null, paymentUrl: null
      };
    }
    // Reuse an existing invoice after closing checkout or timing out.
    if (!state.pendingCheckout.invoiceId) {
      showToast('Формирование счёта ЮKassa...');
      const response = await invoke('create_payment', {
        planCode: selected.planCode, devices,
        amountRub: selected.price, days: selected.days,
        requestId: state.pendingCheckout.requestId
      });
      if (epoch !== state.sessionEpoch) return;
      const invoiceId = response?.invoice_id;
      const url = response?.payment_url || response?.confirmation_url;
      if (response?.provider && response.provider !== 'yookassa') {
        throw new Error('Неожиданный платёжный провайдер.');
      }
      if (typeof invoiceId !== 'string' ||
          !/^[a-zA-Z0-9_-]{1,128}$/.test(invoiceId) ||
          typeof url !== 'string' || !url.startsWith('https://')) {
        throw new Error('Сервер не вернул подтверждённые данные счёта');
      }
      state.pendingCheckout.invoiceId = invoiceId;
      state.pendingCheckout.paymentUrl = url;
    }
    await invoke('open_external_url', { url: state.pendingCheckout.paymentUrl });
    if (epoch !== state.sessionEpoch) return;
    showToast('Ожидаем подтверждение конкретного счёта от сервера');
    for (let attempt = 0; attempt < 24; attempt++) {
      await new Promise(resolve => setTimeout(resolve, 5000));
      if (epoch !== state.sessionEpoch) return;
      const status = await invoke('check_payment', { invoiceId: state.pendingCheckout.invoiceId });
      if (epoch !== state.sessionEpoch) return;
      const paymentStatus = String(status?.status || '').toLowerCase();
      if (['failed', 'canceled', 'cancelled', 'expired'].includes(paymentStatus)) {
        state.pendingCheckout = null;
        showToast('Счёт отменён. Можно создать новый платёж.', true);
        return;
      }
      if (['succeeded', 'paid', 'completed'].includes(paymentStatus) && status?.is_active === true) {
        state.pendingCheckout = null;
        await refreshAccountSnapshot();
        showToast('Оплата подтверждена, подписка обновлена.');
        return;
      }
    }
    showToast('Счёт ожидает подтверждения. Повторное открытие продолжит его проверку.');
  } catch (err) {
    if (epoch === state.sessionEpoch) {
      showToast(typeof err === 'string' ? err : err?.message || 'Не удалось проверить счёт.', true);
    }
  } finally {
    state.paymentBusy = false;
    updatePricingMatrixUi();
  }
}

// Split tunneling (SplitTunnelingScreen.kt)
// Windows has no per-app VPN builder: excluded processes are routed to the
// physical adapter by Xray's process rule, so the picker stores absolute
// executable paths.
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
  // A running tunnel keeps its loaded routing table until the next connect.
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

// The app list is applied by the next manual connection. Never disconnect the
// user's active tunnel just to load a new routing list.
function dismissSplitPending() {
  state.splitPending = false;
  updateSplitPendingCard();
  showToast(uiText('Список приложений применится при следующем подключении VPN.',
    'The app list applies on your next VPN connection.'));
}

// The kernel kill switch lives in the privileged service. This client only
// reads and toggles it, and it never claims protection the service has not
// verified.
function killSwitchDescription(status) {
  const value = status && status.kill_switch ? status.kill_switch.state : '';
  switch (value) {
    case 'disabled':
      return uiText(I18N.ru.killswitch_off, I18N.en.killswitch_off);
    case 'arming':
      return uiText(I18N.ru.killswitch_arming, I18N.en.killswitch_arming);
    case 'active':
      return uiText(I18N.ru.killswitch_active, I18N.en.killswitch_active);
    case 'recovering':
      return uiText(I18N.ru.killswitch_recovering, I18N.en.killswitch_recovering);
    case 'failed':
      return uiText(I18N.ru.killswitch_failed, I18N.en.killswitch_failed);
    case 'recovery_required':
      return uiText(I18N.ru.killswitch_recovery, I18N.en.killswitch_recovery);
    default:
      return uiText('Проверяем состояние…', 'Checking the current state…');
  }
}

function applyKillSwitchStatus(status) {
  const input = document.getElementById('set-killswitch');
  const label = document.getElementById('killswitch-status');
  state.killSwitchStatus = status;
  if (input) {
    input.checked = !!(status && status.kill_switch && status.kill_switch.requested);
    input.disabled = false;
  }
  if (label) label.textContent = killSwitchDescription(status);
}

// The service is the only source of VPN, routing and protection state. This
// client displays what the service measured and never derives it itself.
function serviceStatusText(status) {
  const vpn = status && status.vpn ? status.vpn : null;
  if (!vpn) return uiText(I18N.ru.service_unavailable, I18N.en.service_unavailable);
  const connection = vpn.connected
    ? uiText(I18N.ru.service_connected, I18N.en.service_connected)
    : vpn.state === 'failed'
      ? uiText(I18N.ru.service_failed, I18N.en.service_failed)
      : uiText(I18N.ru.service_ready, I18N.en.service_ready);
  const parts = [
    `VPN: ${connection}`,
    vpn.routes_v4
      ? uiText(I18N.ru.service_ipv4_inside, I18N.en.service_ipv4_inside)
      : uiText(I18N.ru.service_ipv4_outside, I18N.en.service_ipv4_outside),
    vpn.ipv6_protected
      ? uiText(I18N.ru.service_ipv6_inside, I18N.en.service_ipv6_inside)
      : uiText(I18N.ru.service_ipv6_outside, I18N.en.service_ipv6_outside),
    vpn.dns_servers > 0
      ? uiText(I18N.ru.service_dns_inside, I18N.en.service_dns_inside)
      : uiText(I18N.ru.service_dns_outside, I18N.en.service_dns_outside)
  ];
  return parts.join(' · ');
}

async function refreshServiceStatus() {
  const label = document.getElementById('service-status');
  if (!label) return;
  try {
    const status = await invoke('service_status');
    label.textContent = serviceStatusText(status);
  } catch (_) {
    label.textContent = uiText(I18N.ru.service_unavailable, I18N.en.service_unavailable);
  }
}

async function refreshKillSwitchStatus() {
  const input = document.getElementById('set-killswitch');
  const label = document.getElementById('killswitch-status');
  try {
    const status = await invoke('kill_switch_status');
    applyKillSwitchStatus(status);
  } catch (_) {
    state.killSwitchStatus = null;
    if (input) {
      input.checked = false;
      input.disabled = true;
    }
    if (label) label.textContent = uiText(I18N.ru.killswitch_unavailable, I18N.en.killswitch_unavailable);
  }
}

async function setKillSwitchEnabled(enabled) {
  const input = document.getElementById('set-killswitch');
  if (input) input.disabled = true;
  try {
    const status = await invoke('kill_switch_set', { enabled });
    applyKillSwitchStatus(status);
    state.settings.killSwitch = enabled;
    try {
      await invoke('save_setting', { key: 'killSwitch', value: enabled });
    } catch (_) {
      // The kernel state is what matters; the preference is retried next time.
    }
  } catch (error) {
    showToast(typeof error === 'string' ? error
      : uiText('Не удалось изменить защиту.', 'Could not change protection.'), true);
    await refreshKillSwitchStatus();
  } finally {
    if (input) input.disabled = false;
  }
}

