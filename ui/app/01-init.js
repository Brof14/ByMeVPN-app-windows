'use strict';

// Window Controls (Minimize, Maximize, Close)
function setupWindowControls() {
  document.getElementById('btn-minimize')?.addEventListener('click', () => invoke('window_minimize'));
  document.getElementById('btn-maximize')?.addEventListener('click', () => invoke('window_toggle_maximize'));
  document.getElementById('btn-close')?.addEventListener('click', () => invoke('window_close'));
}

// Initial Data Loader
function isTransientSessionRestoreError(error) {
  const message = String(typeof error === 'string' ? error : error?.message || '');
  return /HTTP (?:429|5\d\d)|timeout|истекло время ожидания|не удалось установить защищённое TLS-соединение|ошибка сетевого обмена|не удалось связаться с ByMeVPN API/i.test(message);
}

function isDefinitiveSessionExpiry(error) {
  const message = String(typeof error === 'string' ? error : error?.message || '');
  return /сеанс истёк|session expired|refresh token (?:is )?(?:invalid|revoked)/i.test(message);
}

function sessionRestoreErrorMessage(error) {
  const message = String(typeof error === 'string' ? error : error?.message || '');
  const status = message.match(/HTTP (\d{3})/i)?.[1];
  const savedSession = uiText(
    'Сохранённые данные входа не удалены.',
    'Your saved sign-in data has not been removed.'
  );
  if (/timeout|истекло время ожидания|TLS|ошибка сетевого обмена|не удалось связаться с ByMeVPN API/i.test(message)) {
    return `${savedSession} ${uiText(
      'Сервер авторизации временно недоступен. Проверьте интернет и повторите проверку.',
      'The sign-in server is temporarily unavailable. Check your connection and retry.'
    )}`;
  }
  if (status && (status === '429' || Number(status) >= 500)) {
    return `${savedSession} ${uiText(
      `Сервер авторизации временно не ответил (HTTP ${status}). Повторите проверку.`,
      `The sign-in server did not respond (HTTP ${status}). Retry the check.`
    )}`;
  }
  return `${savedSession} ${uiText(
    'Не удалось проверить сохранённый сеанс. Повторите проверку аккаунта.',
    'Could not verify the saved session. Retry account verification.'
  )}`;
}

function updateSessionRecoveryVpnControl() {
  const panel = document.getElementById('auth-session-recovery');
  const button = document.getElementById('btn-session-recovery-disconnect');
  if (!panel || !button) return;

  button.classList.toggle('hidden', !state.vpnConnected);
  button.textContent = uiText('Отключить VPN', 'Disconnect VPN');

  if (state.authRestoreFailed) {
    panel.classList.remove('hidden');
    return;
  }

  // An expired login must not hide the only manual disconnect action while
  // a tunnel left running by the Windows service is still active.
  if (!state.user && state.vpnConnected) {
    panel.classList.remove('hidden');
    const title = document.getElementById('auth-session-recovery-title');
    const message = document.getElementById('auth-session-message');
    if (title) title.textContent = uiText('VPN всё ещё подключён', 'VPN is still connected');
    if (message) message.textContent = uiText(
      'VPN работает независимо от проверки аккаунта. Его можно отключить здесь или войти в аккаунт ниже.',
      'The VPN remains active independently of account verification. Disconnect it here or sign in below.'
    );
    document.getElementById('btn-retry-session')?.classList.add('hidden');
    return;
  }

  panel.classList.add('hidden');
}

async function loadInitialData() {
  const epoch = state.sessionEpoch;
  // Autostart is owned by the Windows Run registry key, not by settings.json.
  // Read both without delaying startup with sequential calls; never report a
  // stale enabled switch when Windows has disabled that executable.
  const [savedSettings, nativeStartupEnabled] = await Promise.all([
    invoke('get_settings').catch(() => null),
    invoke('startup_enabled').catch(() => null)
  ]);
  if (savedSettings) {
    state.settings = { ...state.settings, ...savedSettings };
    state.preferredServerCode = savedSettings.selectedServerCode || 'auto';
  }
  if (typeof nativeStartupEnabled === 'boolean') {
    state.settings.autoStart = nativeStartupEnabled;
  }
  applySettingsToUi();
  // Updates are checked without an account, so this never waits for login.
  scheduleUpdateChecks();

  // Plans can be requested without an authenticated user. Never show stale
  // local price constants as a live checkout option.
  // Pricing is nonessential for login: never delay startup on /plans timeout.
  let session = null;
  let restoreFailed = false;
  let restoreError = null;
  try {
    session = await invoke('restore_session');
  } catch (error) {
    restoreFailed = !isDefinitiveSessionExpiry(error);
    restoreError = error;
    if (isTransientSessionRestoreError(error)) {
      await new Promise(resolve => setTimeout(resolve, 450));
      if (epoch !== state.sessionEpoch) return;
      try {
        session = await invoke('restore_session');
        restoreFailed = false;
        restoreError = null;
      } catch (retryError) {
        restoreError = retryError;
        restoreFailed = !isDefinitiveSessionExpiry(retryError);
      }
    }
  }
  if (epoch !== state.sessionEpoch) return;
  state.authRestoreFailed = restoreFailed;
  if (session?.user) {
    state.user = session.user;
    setSubscription(session.subscription);
    showAppShell();
  } else {
    showAuthScreen('login');
    if (restoreFailed) {
      document.getElementById('auth-box-login')?.classList.add('hidden');
      document.getElementById('auth-box-register')?.classList.add('hidden');
      document.getElementById('auth-session-recovery')?.classList.remove('hidden');
      const title = document.getElementById('auth-session-recovery-title');
      if (title) title.textContent = uiText(
        'Проверяем сохранённый аккаунт',
        'Checking your saved account'
      );
      document.getElementById('btn-retry-session')?.classList.remove('hidden');
      const recoveryMessage = document.getElementById('auth-session-message');
      if (recoveryMessage) recoveryMessage.textContent = sessionRestoreErrorMessage(restoreError);
      showToast(sessionRestoreErrorMessage(restoreError), true);
    }
  }
  await checkVpnStatus();
  updateSessionRecoveryVpnControl();
  if (state.user && state.settings.autoConnect && !state.vpnConnected) {
    await loadAvailableServers();
    if (state.servers.some(s => s.supported !== false) &&
        ['active', 'trial', 'grace'].includes(state.subscription?.status)) {
      await toggleVpn();
    }
  }
}

async function loadAvailableServers(options = {}) {
  const epoch = state.sessionEpoch;
  if (!options.automaticRetry) clearServerCatalogRetry();

  const inFlight = serverCatalogInFlight;
  if (inFlight?.epoch === epoch) {
    if (!options.forceProbe || inFlight.forceProbe) return inFlight.promise;
    return inFlight.promise.catch(() => false).then(() => {
      if (epoch !== state.sessionEpoch) return false;
      return loadAvailableServers(options);
    });
  }

  const entry = { epoch, forceProbe: options.forceProbe === true, promise: null };
  entry.promise = loadAvailableServersOnce(options, epoch).finally(() => {
    if (serverCatalogInFlight === entry) serverCatalogInFlight = null;
  });
  serverCatalogInFlight = entry;
  return entry.promise;
}

async function loadAvailableServersOnce(options, epoch) {
  try {
    const servers = await fetchServerCatalog(epoch, options);
    if (epoch !== state.sessionEpoch) return false;
    if (!Array.isArray(servers)) throw new Error('Invalid server catalog');
    state.servers = servers;
    if (servers.some(server => Number(server?.ping) > 0 || Number(server?.rtt_ms) > 0)) {
      state.measurementsAt = Date.now();
    }
    state.serversStale = false;
    saveServerCatalogCache(state.servers);
    const preferred = state.servers.find(s => s.code === state.preferredServerCode && s.supported !== false);
    // Never relabel a live tunnel when the server catalog refreshes.
    // The selected endpoint changes only after a successful stop/switch flow.
    if (!state.vpnConnected && !state.connectionBusy) {
      state.selectedServer = preferred || {
        code: 'auto', name: 'Автоматически', country: '', flag: '🌐', ping: 0
      };
      state.autoSelectedServer = state.selectedServer.code === 'auto'
        ? chooseAutomaticServer(state.servers) : null;
    }
    const autoButton = document.getElementById('recommended-server-auto');
    autoButton?.classList.toggle('selected', state.selectedServer.code === 'auto');
    autoButton?.setAttribute('aria-pressed', String(state.selectedServer.code === 'auto'));
    renderServersList();
    updateVpnUi();
    const hasSupportedServer = state.servers.some(server => server.supported !== false);
    if (hasSupportedServer) clearServerCatalogRetry();
    else if (!options.automaticRetry) scheduleServerCatalogRetry(epoch, String(state.user?.id ?? ''));
    return hasSupportedServer;
  } catch (err) {
    if (epoch !== state.sessionEpoch) return false;
    if (!state.servers.length) state.servers = readServerCatalogCache();
    state.serversStale = state.servers.length > 0;
    if (!state.vpnConnected && !state.connectionBusy) {
      const preferred = state.servers.find(s => s.code === state.preferredServerCode && s.supported !== false);
      state.selectedServer = preferred || {
        code: 'auto', name: 'Автоматически', country: '', flag: '🌐', ping: 0
      };
      state.autoSelectedServer = state.selectedServer.code === 'auto'
        ? chooseAutomaticServer(state.servers) : null;
    }
    renderServersList();
    if (!options.automaticRetry) {
      showToast(state.serversStale
        ? uiText('Не удалось обновить серверы. Показаны последние сохранённые локации; для подключения нужна сеть.',
          'Could not refresh servers. Showing the last saved locations; a network connection is required to connect.')
        : serverCatalogErrorMessage(err), true);
      scheduleServerCatalogRetry(epoch, String(state.user?.id ?? ''));
    }
    return false;
  }
}

function clearServerCatalogRetry() {
  if (serverCatalogRetryTimer !== null) clearTimeout(serverCatalogRetryTimer);
  serverCatalogRetryTimer = null;
  serverCatalogRetryAttempt = 0;
  serverCatalogRetryOwner = null;
}

function canRetryServerCatalog(epoch, accountId) {
  const subscription = state.subscription;
  return Boolean(state.user?.id) && epoch === state.sessionEpoch &&
    String(state.user.id) === accountId &&
    ['active', 'trial', 'grace'].includes(subscription?.status) &&
    !subscriptionExpired(subscription) && !state.vpnConnected &&
    !state.connectionBusy && (state.servers.length === 0 || state.serversStale);
}

function scheduleServerCatalogRetry(epoch, accountId) {
  if (!canRetryServerCatalog(epoch, accountId)) {
    clearServerCatalogRetry();
    return;
  }
  if (serverCatalogRetryOwner &&
      (serverCatalogRetryOwner.epoch !== epoch || serverCatalogRetryOwner.accountId !== accountId)) {
    clearServerCatalogRetry();
  }
  serverCatalogRetryOwner = { epoch, accountId };
  if (serverCatalogRetryTimer !== null) return;
  const delay = SERVER_CATALOG_RETRY_DELAYS_MS[serverCatalogRetryAttempt];
  if (delay === undefined) return;
  serverCatalogRetryAttempt += 1;
  serverCatalogRetryTimer = setTimeout(async () => {
    serverCatalogRetryTimer = null;
    if (!canRetryServerCatalog(epoch, accountId)) {
      clearServerCatalogRetry();
      return;
    }
    const loaded = await loadAvailableServers({ automaticRetry: true });
    if (loaded || !canRetryServerCatalog(epoch, accountId)) {
      clearServerCatalogRetry();
      return;
    }
    scheduleServerCatalogRetry(epoch, accountId);
  }, delay);
  serverCatalogRetryTimer?.unref?.();
}

const SERVER_CATALOG_CACHE_KEY = 'bymevpn.server-catalog.v1';
const SERVER_CATALOG_FIELDS = [
  'name', 'name_en', 'country', 'country_en', 'country_code', 'city', 'city_en', 'flag',
  'protocol', 'security'
];

function sanitizeCachedServerCatalog(value) {
  if (!Array.isArray(value)) return [];
  return value.slice(0, 200).flatMap(server => {
    if (!server || typeof server !== 'object' ||
        typeof server.code !== 'string' || !/^[a-z0-9._-]{1,64}$/i.test(server.code) ||
        typeof server.supported !== 'boolean') return [];
    const safe = { code: server.code, supported: server.supported };
    for (const field of SERVER_CATALOG_FIELDS) {
      if (typeof server[field] === 'string') safe[field] = server[field].slice(0, 100);
    }
    if (['tcp_rtt', 'vpn_https', 'tcp_connect'].includes(server.ping_method)) {
      safe.ping_method = server.ping_method;
    }
    // Cached catalog entries can outlive the network and server settings.
    // Never show an old measurement as current latency.
    safe.ping = 0;
    safe.rtt_ms = 0;
    return [safe];
  });
}

function readServerCatalogCache() {
  try {
    return sanitizeCachedServerCatalog(JSON.parse(localStorage.getItem(SERVER_CATALOG_CACHE_KEY) || 'null'));
  } catch (_) {
    return [];
  }
}

function saveServerCatalogCache(servers) {
  try {
    const safe = sanitizeCachedServerCatalog(servers);
    if (safe.length) localStorage.setItem(SERVER_CATALOG_CACHE_KEY, JSON.stringify(safe));
  } catch (_) {
    // Storage is only a convenience; the live API remains authoritative.
  }
}

async function fetchServerCatalog(epoch, { forceProbe = false } = {}) {
  for (let attempt = 0; attempt < 2; attempt += 1) {
    try {
      return await invoke('get_servers', forceProbe ? { forceProbe: true } : {});
    } catch (error) {
      const raw = String(typeof error === 'string' ? error : error?.message || '');
      const retryable = /HTTP (?:429|5\d\d)|timeout|истекло время ожидания|не удалось установить защищённое TLS-соединение|ошибка сетевого обмена|не удалось связаться с ByMeVPN API/i.test(raw);
      if (attempt !== 0 || !retryable) throw error;
      await new Promise(resolve => setTimeout(resolve, 500));
      if (epoch !== state.sessionEpoch) return null;
    }
  }
  return null;
}

function serverCatalogErrorMessage(error) {
  const raw = String(typeof error === 'string' ? error : error?.message || '');
  if (/HTTP 401|UNAUTHORIZED|сначала войдите|сеанс истёк/i.test(raw)) {
    return uiText('Сеанс API истёк. Обновите аккаунт или войдите снова.',
      'The API session expired. Refresh your account or sign in again.');
  }
  if (/DEVICE_LIMIT/i.test(raw)) {
    return uiText('Достигнут лимит устройств. Удалите старое устройство или увеличьте лимит в Telegram-боте.',
      'Device limit reached. Remove an old device or upgrade the limit in the Telegram bot.');
  }
  if (/HTTP 403|SUBSCRIPTION_REQUIRED/i.test(raw)) {
    return uiText('Серверы недоступны для текущего статуса подписки. Обновите аккаунт.',
      'Servers are unavailable for the current subscription. Refresh your account.');
  }
  if (/HTTP 404|не вернул список доступных локаций/i.test(raw)) {
    return uiText('API не вернул список серверов. Обновите приложение или повторите позже.',
      'The API did not return a server list. Update the app or try again later.');
  }
  if (/HTTP (?:429|5\d\d)|timeout|истекло время ожидания/i.test(raw)) {
    return uiText('Сервис серверов временно недоступен. Список будет загружен при повторной попытке.',
      'The server service is temporarily unavailable. Retry to load the list.');
  }
  return uiText('Не удалось связаться с API серверов. Проверьте интернет и нажмите «Обновить».',
    'Could not reach the server API. Check your internet and press “Refresh”.');
}

// Android V2 offers exact device-scoped SKUs; prices are never extrapolated.
const VERIFIED_PLAN_TYPES = Object.freeze({
  month: { sku: '1m', days: 30, months: 1 },
  quarter: { sku: '3m', days: 120, months: 4 },
  half_year: { sku: '6m', days: 240, months: 8 },
  year: { sku: '12m', days: 450, months: 15 }
});

async function loadPricingCatalog() {
  const epoch = state.sessionEpoch;
  state.catalogReady = false;
  state.pricingLoading = true;
  state.pricingLoadError = '';
  state.availableDeviceCounts = [];
  updatePricingMatrixUi();
  try {
    // The native broker aggregates authenticated Android V2 catalog tiers.
    const plans = await invoke('get_plans');
    if (epoch !== state.sessionEpoch) return;
    if (!Array.isArray(plans)) throw new Error('Invalid Android V2 catalog');
    const catalog = { 2: {}, 5: {}, 10: {} };
    for (const devices of [2, 5, 10]) {
      for (const [key, meta] of Object.entries(VERIFIED_PLAN_TYPES)) {
        const planCode = meta.sku + '_d' + devices;
        const offer = plans.find(p => p.code === planCode &&
          p.devices === devices && p.days === meta.days &&
          Number.isSafeInteger(p.price_rub) && p.price_rub > 0);
        if (!offer) continue;
        catalog[devices][key] = {
          price: offer.price_rub, days: offer.days, planCode,
          purchaseEnabled: offer.purchase_enabled === true
        };
      }
    }
    state.availableDeviceCounts = [2, 5, 10].filter(devices =>
      Object.keys(catalog[devices]).length > 0);
    if (!state.availableDeviceCounts.length) throw new Error('No verified mobile V2 plans');
    for (const devices of [2, 5, 10]) PRICING_MATRIX[devices] = catalog[devices];
    state.catalogReady = true;
  } catch (err) {
    if (epoch !== state.sessionEpoch) return;
    state.catalogReady = false;
    state.availableDeviceCounts = [];
    state.pricingLoadError = pricingCatalogErrorMessage(err);
    for (const devices of [2, 5, 10]) PRICING_MATRIX[devices] = {};
  }
  if (epoch !== state.sessionEpoch) return;
  state.pricingLoading = false;
  updatePricingMatrixUi();
}

function pricingCatalogErrorMessage(error) {
  const raw = String(typeof error === 'string' ? error : error?.message || '');
  if (/HTTP 404|каталог недоступен|not deployed/i.test(raw)) {
    return uiText('Покупка пока недоступна. Попробуйте позже.', 'Purchases are temporarily unavailable. Please try again later.');
  }
  return uiText('Не удалось загрузить тарифы. Попробуйте ещё раз.', 'Could not load plans. Please try again.');
}

// UI State Toggles: Auth vs App Shell
let subscriptionExpiryTimer = null;

function subscriptionRemaining(sub) {
  const seconds = sub?.seconds_remaining;
  if (!Number.isFinite(seconds) || seconds <= 0) return null;
  const syncedAt = sub._receivedAt;
  if (!Number.isFinite(syncedAt)) return seconds;
  return Math.max(0, seconds - Math.floor(Math.max(0, Date.now() - syncedAt) / 1000));
}

function subscriptionExpired(sub) {
  return subscriptionRemaining(sub) === 0;
}

function setSubscription(value) {
  if (subscriptionExpiryTimer) clearTimeout(subscriptionExpiryTimer);
  subscriptionExpiryTimer = null;
  state.subscription = value && typeof value === 'object' ? { ...value, _receivedAt: Date.now() } : value;
  const current = state.subscription;
  const schedule = () => {
    if (state.subscription !== current) return;
    const remaining = subscriptionRemaining(current);
    if (remaining === null) return;
    if (remaining <= 0) {
      updateSubscriptionUi();
      updateVpnUi();
      updateDevicesUi();
      if (state.user) void refreshAccountSnapshot();
      return;
    }
    subscriptionExpiryTimer = setTimeout(schedule, Math.min(remaining * 1000, 2147483647));
    subscriptionExpiryTimer?.unref?.();
  };
  schedule();
  if (state.user && ['active', 'trial', 'grace'].includes(current?.status) &&
      !subscriptionExpired(current) && (state.servers.length === 0 || state.serversStale)) {
    scheduleServerCatalogRetry(state.sessionEpoch, String(state.user.id));
  } else {
    clearServerCatalogRetry();
  }
}

function showAuthScreen(box = 'login') {
  clearServerCatalogRetry();
  document.getElementById('view-auth')?.classList.remove('hidden');
  document.getElementById('view-auth')?.setAttribute('data-auth-mode', box);
  document.getElementById('view-app-shell')?.classList.add('hidden');
  // Do not carry a previous session-recovery warning into a fresh sign-in.
  document.getElementById('auth-session-recovery')?.classList.add('hidden');
  document.getElementById('btn-retry-session')?.classList.add('hidden');
  document.getElementById('btn-session-recovery-disconnect')?.classList.add('hidden');
  const recoveryMessage = document.getElementById('auth-session-message');
  if (recoveryMessage) recoveryMessage.textContent = '';
  
  if (box === 'login') {
    document.getElementById('auth-box-login')?.classList.remove('hidden');
    document.getElementById('auth-box-register')?.classList.add('hidden');
  } else {
    document.getElementById('auth-box-login')?.classList.add('hidden');
    document.getElementById('auth-box-register')?.classList.remove('hidden');
  }
}

function showAppShell() {
  state.sessionEpoch += 1;
  const accountId = String(state.user?.id ?? '');
  if (state.activeAccountId && accountId && state.activeAccountId !== accountId) {
    // A cached catalog belongs to the account that loaded it; never show it
    // to a different account during an in-session account switch.
    state.servers = [];
    state.serversStale = false;
    try { localStorage.removeItem(SERVER_CATALOG_CACHE_KEY); } catch (_) { /* optional cache */ }
  }
  state.activeAccountId = accountId || null;
  clearServerCatalogRetry();
  state.devicesRefreshGeneration += 1;
  state.devices = [];
  state.devicesSupported = false;
  state.devicesLoaded = false;
  state.devicesUnavailable = false;
  state.devicesRefreshing = false;
  document.getElementById('view-auth')?.classList.add('hidden');
  document.getElementById('view-app-shell')?.classList.remove('hidden');
  updateUserUi();
  updateSubscriptionUi();
  updatePricingMatrixUi();
  updateVpnUi();
  void refreshAccountSnapshot();
  void loadAvailableServers();
  void loadPricingCatalog();
}

// Tab Switching
function switchTab(tabId) {
  state.currentTab = tabId;
  document.getElementById('app-sidebar')?.classList?.toggle('hidden',
    ['tab-pricing', 'tab-trial'].includes(tabId));

  // Android keeps the originating bottom tab selected on secondary screens.
  const pricingOrigin = state.pricingReturnTab;
  const rootTab = tabId === 'tab-servers' ? 'tab-home'
    : tabId === 'tab-pricing'
      ? (['tab-account', 'tab-trial', 'tab-devices', 'tab-renewal'].includes(pricingOrigin) ? 'tab-account' : 'tab-home')
    : ['tab-devices', 'tab-renewal'].includes(tabId) ? 'tab-account'
    : tabId === 'tab-trial' ? 'tab-account'
    : tabId === 'tab-support'
      ? (state.supportReturnTab === 'tab-home' ? 'tab-home' : 'tab-account')
    : ['tab-advanced', 'tab-split-tunnel'].includes(tabId) ? 'tab-settings' : tabId;
  document.querySelectorAll('.sidebar-tab').forEach(btn => {
    const selected = btn.dataset.tab === rootTab;
    btn.classList.toggle('active', selected);
    if (selected) btn.setAttribute('aria-current', 'page');
    else btn.removeAttribute('aria-current');
  });

  // Update tab content visibility
  document.querySelectorAll('.tab-content').forEach(tab => {
    // Android's server picker is a bottom sheet over the existing Home.
    tab.classList.toggle('active', tab.id === tabId || (tabId === 'tab-servers' && tab.id === 'tab-home'));
  });

  // Update top header title
  const titleEl = document.getElementById('page-title');
  const lang = effectiveLanguage();
  const dict = I18N[lang] || I18N.ru;
  const backTarget = getPageBackTarget(tabId);
  const pageBack = document.getElementById('btn-page-back');
  pageBack?.classList?.toggle('hidden', !backTarget || tabId === 'tab-pricing');
  if (pageBack) {
    pageBack.title = dict.back || (lang === 'ru' ? 'Назад' : 'Back');
    pageBack.setAttribute('aria-label', pageBack.title);
  }

  switch (tabId) {
    case 'tab-home':
      titleEl.textContent = dict.nav_connection;
      break;
    case 'tab-pricing':
      titleEl.textContent = lang === 'ru' ? 'Подключение доступа' : 'Subscribe';
      break;
    case 'tab-trial':
      titleEl.textContent = dict.trial_page_title;
      break;
    case 'tab-servers':
      titleEl.textContent = lang === 'ru' ? 'Серверы' : 'Servers';
      void autoMeasureServerLatencyIfNeeded();
      break;
    case 'tab-account':
      titleEl.textContent = dict.nav_account;
      break;
    case 'tab-settings':
      titleEl.textContent = dict.nav_settings;
      break;
    case 'tab-devices':
      titleEl.textContent = lang === 'ru' ? 'Мои устройства' : 'My devices';
      break;
    case 'tab-renewal':
      titleEl.textContent = lang === 'ru' ? 'Автопродление' : 'Auto-renewal';
      break;
    case 'tab-support':
      titleEl.textContent = lang === 'ru' ? 'Помощь' : 'Help';
      break;
    case 'tab-advanced':
      titleEl.textContent = lang === 'ru' ? 'Дополнительно' : 'More settings';
      break;
    case 'tab-split-tunnel':
      titleEl.textContent = lang === 'ru' ? 'Раздельное туннелирование' : 'Split tunneling';
      void loadSplitApps();
      break;
  }

  // Android keeps the Home brand behind the server sheet and titles each page
  // beside its back control. Pricing owns a separate full-screen top bar.
  const homeHeader = tabId === 'tab-home' || tabId === 'tab-servers';
  document.getElementById('mobile-header-brand')?.classList?.toggle('hidden', !homeHeader);
  document.getElementById('btn-top-help')?.classList?.toggle('hidden', !homeHeader);
  titleEl?.classList?.toggle('hidden', homeHeader || tabId === 'tab-pricing');
  if (tabId === 'tab-trial') updateTrialScreen();
}

function getPageBackTarget(tabId) {
  if (tabId === 'tab-trial') return state.trialReturnTab || 'tab-account';
  if (tabId === 'tab-pricing') return state.pricingReturnTab || 'tab-home';
  if (tabId === 'tab-support') return state.supportReturnTab || 'tab-account';
  return {
    'tab-settings': 'tab-home',
    'tab-account': 'tab-home',
    'tab-advanced': 'tab-settings',
    'tab-split-tunnel': 'tab-advanced',
    'tab-devices': 'tab-account',
    'tab-renewal': 'tab-account'
  }[tabId] || null;
}

function handlePageBack() {
  const target = getPageBackTarget(state.currentTab);
  if (target) switchTab(target);
}

function openTrialScreen() {
  state.trialReturnTab = state.currentTab === 'tab-trial'
    ? 'tab-account' : state.currentTab;
  state.trialPageChecking = Boolean(state.user?.id);
  switchTab('tab-trial');
  updateTrialScreen();
  if (state.user?.id) void refreshTrialScreen();
}

async function refreshTrialScreen() {
  const epoch = state.sessionEpoch;
  const accountId = String(state.user?.id ?? '');
  if (!accountId) {
    state.trialPageChecking = false;
    updateTrialScreen();
    return;
  }
  state.trialPageChecking = true;
  updateTrialScreen();
  try {
    await refreshAccountSnapshot();
  } finally {
    if (state.sessionEpoch === epoch && String(state.user?.id ?? '') === accountId) {
      state.trialPageChecking = false;
      updateTrialScreen();
    }
  }
}

function openPricingScreen() {
  state.pricingReturnTab = state.currentTab;
  switchTab('tab-pricing');
}

function openSupportScreen() {
  state.supportReturnTab = ['tab-home', 'tab-servers'].includes(state.currentTab)
    ? 'tab-home' : 'tab-account';
  switchTab('tab-support');
}

function nextFaqExpandedIndex(expandedIndex, selectedIndex) {
  return expandedIndex === selectedIndex ? null : selectedIndex;
}

function setFaqExpandedIndex(selectedIndex) {
  const items = Array.from(document.querySelectorAll('#modal-faq .faq-accordion-item'));
  const current = items.findIndex(item => item.classList.contains('expanded'));
  const nextIndex = nextFaqExpandedIndex(current < 0 ? null : current, selectedIndex);
  items.forEach((item, index) => {
    const expanded = index === nextIndex;
    item.classList.toggle('expanded', expanded);
    item.querySelector('.faq-item-toggle')?.setAttribute('aria-expanded', String(expanded));
    item.querySelector('.faq-item-body')?.setAttribute('aria-hidden', String(!expanded));
  });
}

// Event Listeners Binding
function setupEventListeners() {
  // Auth navigation links
  document.getElementById('link-goto-register')?.addEventListener('click', (e) => {
    e.preventDefault();
    showAuthScreen('register');
  });

  document.getElementById('link-goto-login')?.addEventListener('click', (e) => {
    e.preventDefault();
    showAuthScreen('login');
  });

  // Match Android's tappable cards with accessible desktop keyboard actions.
  document.querySelectorAll('[role="button"][tabindex="0"]').forEach(element => {
    element.addEventListener('keydown', event => {
      if (event.key === 'Enter' || event.key === ' ') {
        event.preventDefault();
        element.click();
      }
    });
  });

  // Clear a field error as soon as the user corrects that field.
  for (const [inputId, errorId] of [
    ['login-email', 'login-email-error'],
    ['register-email', 'register-email-error']
  ]) {
    document.getElementById(inputId)?.addEventListener('input', () => {
      setFieldError(errorId, '', inputId);
    });
  }

  // Forms submission
  document.getElementById('form-login')?.addEventListener('submit', handleLogin);
  document.getElementById('form-register')?.addEventListener('submit', handleRegister);
  document.getElementById('btn-email-code-verify')?.addEventListener('click', handleEmailVerification);
  document.getElementById('btn-email-code-resend')?.addEventListener('click', handleEmailCodeResend);
  document.getElementById('btn-email-code-change')?.addEventListener('click', returnToEmailForm);
  document.getElementById('email-verification-code')?.addEventListener('input', event => {
    event.target.value = String(event.target.value || '').replace(/[^0-9]/g, '').slice(0, 6);
    const error = document.getElementById('email-code-error');
    if (error) {
      error.textContent = '';
      error.classList.add('hidden');
    }
  });
  document.getElementById('btn-retry-session')?.addEventListener('click', async () => {
    document.getElementById('btn-retry-session')?.classList.add('hidden');
    await loadInitialData();
  });
  document.getElementById('btn-session-recovery-disconnect')?.addEventListener('click', async () => {
    const button = document.getElementById('btn-session-recovery-disconnect');
    if (!button || button.disabled) return;
    button.disabled = true;
    try {
      await invoke('vpn_stop');
      state.vpnConnected = false;
      state.vpnVerified = false;
      state.reconnectPending = false;
      state.vpnPhase = 'idle';
      state.connectionError = null;
      for (const key of ['pollInterval', 'timerInterval']) {
        if (state[key]) clearInterval(state[key]);
        state[key] = null;
      }
      showToast(uiText('VPN отключён', 'VPN disconnected'));
      updateSessionRecoveryVpnControl();
    } catch (error) {
      showToast(typeof error === 'string' ? error : error?.message ||
        uiText('Не удалось отключить VPN.', 'Could not disconnect the VPN.'), true);
    } finally {
      button.disabled = false;
    }
  });

  // Google sign in buttons
  document.getElementById('btn-google-login')?.addEventListener('click', handleGoogleAuth);
  document.getElementById('btn-google-register')?.addEventListener('click', handleGoogleAuth);

  // Telegram login buttons
  document.getElementById('btn-tg-login-modal')?.addEventListener('click', startTelegramAuthFlow);
  document.getElementById('btn-tg-register-modal')?.addEventListener('click', startTelegramAuthFlow);
  // Manual subscription links are not authentication credentials. The
  // deprecated native telegram_login command was deliberately unregistered
  // because it fabricated an active account without server verification.
  // Authenticated bot sessions are the only supported Telegram sign-in flow.

  // Sidebar navigation
  document.querySelectorAll('.sidebar-tab').forEach(btn => {
    btn.addEventListener('click', () => switchTab(btn.dataset.tab));
  });

  document.getElementById('btn-page-back')?.addEventListener('click', () => {
    handlePageBack();
  });

  // Subpage Back Buttons
  document.getElementById('btn-back-from-devices')?.addEventListener('click', () => switchTab('tab-account'));
  document.getElementById('btn-back-from-renewal')?.addEventListener('click', () => switchTab('tab-account'));
  document.getElementById('btn-back-from-support')?.addEventListener('click', handlePageBack);
  document.getElementById('btn-back-from-advanced')?.addEventListener('click', () => switchTab('tab-settings'));

  // Account Subpages Triggers
  document.getElementById('btn-acc-open-devices')?.addEventListener('click', () => switchTab('tab-devices'));
  document.getElementById('btn-account-open-pricing')?.addEventListener('click', openPricingScreen);
  document.getElementById('btn-account-open-renewal')?.addEventListener('click', () => {
    switchTab('tab-renewal');
    void refreshRenewal();
  });
  document.getElementById('btn-account-trial')?.addEventListener('click', openTrialScreen);
  document.getElementById('btn-account-pricing')?.addEventListener('click', openPricingScreen);
  document.getElementById('btn-renewal-refresh')?.addEventListener('click', refreshRenewal);
  document.getElementById('btn-renewal-cancel')?.addEventListener('click', confirmCancelRenewal);
  document.getElementById('btn-renewal-enable')?.addEventListener('click', confirmEnableRenewal);
  document.getElementById('btn-renewal-telegram')?.addEventListener('click', openRenewalTelegram);
  document.getElementById('btn-acc-open-support')?.addEventListener('click', openSupportScreen);
  document.getElementById('btn-account-refresh')?.addEventListener('click', async () => {
    await refreshAccountSnapshot(true);
    await loadAvailableServers();
  });
  document.getElementById('btn-account-copy-id')?.addEventListener('click', handleCopyAccountId);
  document.getElementById('btn-account-settings-open')?.addEventListener('click', () => openModal('modal-account-settings'));
  document.getElementById('btn-language-dialog')?.addEventListener('click', () => openModal('modal-language'));
  document.getElementById('btn-trial-activate')?.addEventListener('click', handleActivateTrial);
  document.getElementById('btn-trial-plans')?.addEventListener('click', openPricingScreen);
  document.getElementById('btn-pricing-back')?.addEventListener('click', handlePageBack);
  document.getElementById('btn-pricing-retry')?.addEventListener('click', () => { void loadPricingCatalog(); });
  document.getElementById('row-open-advanced-settings')?.addEventListener('click', () => switchTab('tab-advanced'));
  document.getElementById('row-open-split-tunnel')?.addEventListener('click', () => switchTab('tab-split-tunnel'));
  document.getElementById('btn-back-from-split-tunnel')?.addEventListener('click', () => switchTab('tab-advanced'));
  document.getElementById('set-split-tunnel')?.addEventListener('change', event => {
    void setSplitTunnelEnabled(event.target.checked === true);
  });
  document.getElementById('btn-split-reset')?.addEventListener('click', () => {
    void persistSplitApps([]);
  });
  document.getElementById('split-search')?.addEventListener('input', event => {
    state.splitQuery = String(event.target.value || '');
    updateSplitToolbar();
    renderSplitApps();
  });
  document.getElementById('btn-split-clear-search')?.addEventListener('click', () => {
    state.splitQuery = '';
    const field = document.getElementById('split-search');
    if (field) field.value = '';
    updateSplitToolbar();
    renderSplitApps();
  });
  document.getElementById('btn-split-reconnect')?.addEventListener('click', () => {
    void reconnectForSplitTunnel();
  });
  // One delegated listener keeps a 300-row catalog cheap to render.
  document.getElementById('split-app-list')?.addEventListener('click', event => {
    const row = event.target.closest?.('.split-app-row');
    if (row?.dataset?.path) toggleSplitApp(row.dataset.path);
  });

  // Android's exact drawable is primary. Keep the built-in vector shield
  // available if an installation unexpectedly cannot load its bundled PNG.
  document.querySelectorAll('.vpn-shield-image').forEach(img => {
    const showVectorFallback = () => {
      img.style.display = 'none';
      img.nextElementSibling?.classList?.add('is-fallback-visible');
    };
    img.addEventListener('error', showVectorFallback, { once: true });
    if (img.complete && img.naturalWidth === 0) showVectorFallback();
  });

  // VPN connection toggle
  document.getElementById('vpn-power-ring')?.addEventListener('click', toggleVpn);
  document.getElementById('vpn-power-ring-off')?.addEventListener('click', toggleVpn);
  document.getElementById('btn-toggle-vpn')?.addEventListener('click', () => {
    if (!state.vpnConnected && (!state.subscription || state.subscription.status === 'unknown')) {
      void refreshAccountSnapshot(true);
    } else {
      void toggleVpn();
    }
  });

  // Server selection triggers
  document.getElementById('btn-open-server-picker')?.addEventListener('click', () => switchTab('tab-servers'));
  document.getElementById('btn-active-location-pill')?.addEventListener('click', () => switchTab('tab-servers'));
  document.getElementById('row-server-info')?.addEventListener('click', () => switchTab('tab-servers'));
  document.getElementById('btn-back-from-servers')?.addEventListener('click', () => switchTab('tab-home'));
  document.getElementById('tab-servers')?.addEventListener('click', event => {
    if (event.target === event.currentTarget) switchTab('tab-home');
  });
  document.getElementById('btn-refresh-servers')?.addEventListener('click', async () => {
    const button = document.getElementById('btn-refresh-servers');
    if (button?.disabled) return;
    if (button) button.disabled = true;
    try {
      await loadAvailableServers();
    } finally {
      if (button) button.disabled = false;
    }
  });
  document.getElementById('btn-measure-server-latency')?.addEventListener('click', async () => {
    const button = document.getElementById('btn-measure-server-latency');
    // Пинг меряется напрямую через TCP и не зависит от туннеля, поэтому
    // проверка задержки работает и при подключённом VPN.
    if (!button || state.latencyRefreshing || state.connectionBusy || state.serverSwitchBusy) return;
    state.latencyRefreshing = true;
    // Never leave the control disabled if a native probe task dies without
    // emitting its final event. The watchdog only clears the busy flag; it
    // never invents a latency value.
    clearTimeout(state.latencyWatchdog);
    state.latencyWatchdog = setTimeout(() => {
      state.latencyRefreshing = false;
      updateVpnUi();
    }, 30000);
    button.disabled = true;
    button.setAttribute('aria-busy', 'true');
    const label = button.querySelector('[data-latency-label]');
    if (label) label.textContent = uiText(I18N.ru.server_latency_checking, I18N.en.server_latency_checking);
    try {
      const loaded = await loadAvailableServers({ forceProbe: true });
      if (!loaded || !state.servers.some(server => [-3, -4].includes(Number(server.ping)))) {
        clearTimeout(state.latencyWatchdog);
        state.latencyRefreshing = false;
      }
      updateVpnUi();
    } catch {
      clearTimeout(state.latencyWatchdog);
      state.latencyRefreshing = false;
      updateVpnUi();
    }
  });
  document.getElementById('recommended-server-auto')?.addEventListener('click', () => {
    state.autoSelectedServer = chooseAutomaticServer(state.servers);
    void selectServer({ code: 'auto', name: 'Автоматически', country: '', flag: '🌐', ping: 0 });
  });
  // The quick bypass strip must not be a dead end: Android exposes the
  // corresponding switch under Settings > Connection.
  document.getElementById('btn-toggle-bypass-quick')?.addEventListener('click', () =>
    switchTab('tab-settings'));

  // Pricing / Subscription triggers
  document.getElementById('btn-home-activate-trial')?.addEventListener('click', handleActivateTrial);
  document.getElementById('btn-no-plan-trial')?.addEventListener('click', handleHomeNoPlanAction);
  document.getElementById('btn-no-plan-telegram')?.addEventListener('click', startTelegramAuthFlow);
  document.getElementById('btn-pricing-activate-trial')?.addEventListener('click', handleActivateTrial);
  document.getElementById('btn-home-all-tariffs')?.addEventListener('click', openPricingScreen);
  document.getElementById('btn-no-plan-pricing')?.addEventListener('click', openPricingScreen);
  document.getElementById('btn-open-manage-pricing')?.addEventListener('click', openPricingScreen);
  document.getElementById('btn-acc-renew')?.addEventListener('click', openPricingScreen);

  // Support subpage actions
  document.getElementById('btn-open-support-telegram')?.addEventListener('click', handleOpenTelegramSupport);
  // «Нашли баг» ведёт туда же, куда и основная кнопка поддержки.
  document.getElementById('card-support-feedback')?.addEventListener('click', handleOpenTelegramSupport);
  document.getElementById('card-support-email')?.addEventListener('click', handleOpenSupportEmail);
  document.getElementById('btn-devices-upgrade')?.addEventListener('click', () => {
    invoke('open_external_url', { url: 'https://t.me/ByMeVPNbot' })
      .catch(() => showToast(uiText('Не удалось открыть Telegram. Найдите @ByMeVPNbot.', 'Could not open Telegram. Search for @ByMeVPNbot.'), true));
  });
  document.getElementById('btn-devices-retry')?.addEventListener('click', () => {
    if (!state.devicesRefreshing) void refreshAccountSnapshot();
  });
  document.getElementById('card-support-faq')?.addEventListener('click', () => openModal('modal-faq'));
  document.getElementById('card-support-legal')?.addEventListener('click', () => openLegalModal('terms'));
  document.getElementById('card-support-about')?.addEventListener('click', () => openLegalModal('about'));

  // Telegram bot payment button
  document.getElementById('btn-pay-telegram-bot')?.addEventListener('click', () => {
    const url = 'https://t.me/ByMeVPNbot';
    invoke('open_external_url', { url }).catch(() => showToast(uiText('Не удалось открыть ссылку.', 'Could not open the link.'), true));
  });

  // Paywall modal actions
  document.getElementById('btn-paywall-trial')?.addEventListener('click', handleActivateTrial);
  document.getElementById('btn-paywall-yookassa-action')?.addEventListener('click', () => {
    closeModal('modal-paywall');
    handlePayYooKassa();
  });
  document.getElementById('btn-paywall-tg-action')?.addEventListener('click', () => {
    closeModal('modal-paywall');
    const url = 'https://t.me/ByMeVPNbot';
    invoke('open_external_url', { url }).catch(() => showToast(uiText('Не удалось открыть ссылку.', 'Could not open the link.'), true));
  });

  document.querySelectorAll('.paywall-mini-tariffs .tariff-card').forEach(card => {
    card.addEventListener('click', () => {
      document.querySelectorAll('.paywall-mini-tariffs .tariff-card').forEach(c => c.classList.remove('selected'));
      card.classList.add('selected');
      state.selectedPlanCode = card.dataset.pwPlan || 'year';
      updatePricingMatrixUi();
    });
  });

  // Device tabs on pricing screen
  document.querySelectorAll('.dev-seg-btn').forEach(btn => {
    btn.addEventListener('click', () => {
      document.querySelectorAll('.dev-seg-btn').forEach(b => b.classList.remove('active'));
      btn.classList.add('active');
      state.selectedDevicesCount = parseInt(btn.dataset.devices, 10);
      updatePricingMatrixUi();
    });
  });

  // Tariff cards selection
  document.querySelectorAll('.tariff-card[data-plan]').forEach(card => {
    card.addEventListener('click', () => {
      if (card.getAttribute('aria-disabled') === 'true') return;
      state.selectedPlanCode = card.dataset.plan;
      updatePricingMatrixUi();
    });
  });

  // Payment button
  document.getElementById('btn-pay-yookassa')?.addEventListener('click', handlePayYooKassa);

  // Support & FAQ triggers
  document.getElementById('btn-top-help')?.addEventListener('click', () => openModal('modal-faq'));
  document.getElementById('home-error-support')?.addEventListener('click', openSupportScreen);
  document.getElementById('btn-vpn-health-check')?.addEventListener('click', () => {
    openModal('modal-vpn-health');
    void refreshVpnHealth();
    void loadServiceHealth();
  });
  document.getElementById('btn-service-logs')?.addEventListener('click', () => {
    void showServiceLogs();
  });
  document.getElementById('btn-diagnostics-copy')?.addEventListener('click', async () => {
    const result = document.getElementById('diagnostics-copy-result');
    try {
      const report = await invoke('diagnostics_report');
      await navigator.clipboard.writeText(report);
      if (result) result.textContent = uiText(I18N.ru.diagnostics_copied, I18N.en.diagnostics_copied);
    } catch (_) {
      if (result) result.textContent = uiText(I18N.ru.diagnostics_copy_failed, I18N.en.diagnostics_copy_failed);
    }
  });
  document.getElementById('btn-vpn-health-refresh')?.addEventListener('click', () => {
    void refreshVpnHealth();
  });
  document.getElementById('tile-faq-modal')?.addEventListener('click', () => openModal('modal-faq'));
  document.getElementById('tile-support-telegram')?.addEventListener('click', handleOpenTelegramSupport);

  // Legal docs triggers
  document.getElementById('tile-privacy-policy')?.addEventListener('click', () => openLegalModal('privacy'));
  document.getElementById('tile-terms-of-use')?.addEventListener('click', () => openLegalModal('terms'));
  document.getElementById('link-pricing-privacy')?.addEventListener('click', (e) => { e.preventDefault(); openLegalModal('privacy'); });
  document.getElementById('link-pricing-terms')?.addEventListener('click', (e) => { e.preventDefault(); openLegalModal('terms'); });

  // Account actions (Logout / Delete)
  document.getElementById('btn-acc-logout')?.addEventListener('click', handleLogout);
  document.getElementById('btn-acc-delete')?.addEventListener('click', handleDeleteAccount);

  // Settings switches
  document.getElementById('set-autostart')?.addEventListener('change', (e) => handleSettingChange('autoStart', e.target.checked));
  document.getElementById('set-autoconnect')?.addEventListener('change', e => handleSettingChange('autoConnect', e.target.checked));
  document.getElementById('set-autoreconnect')?.addEventListener('change', e => handleSettingChange('autoReconnect', e.target.checked));
  document.getElementById('set-background')?.addEventListener('change', (e) => handleSettingChange('stayConnectedInBackground', e.target.checked));
  document.getElementById('set-background-updates')?.addEventListener('change', (e) => handleSettingChange('backgroundUpdates', e.target.checked));
  document.getElementById('btn-check-updates')?.addEventListener('click', () => void checkForUpdates({ manual: true }));
  document.getElementById('btn-update-install')?.addEventListener('click', () => void installAvailableUpdate());
  document.getElementById('btn-update-later')?.addEventListener('click', dismissUpdateBanner);
  document.getElementById('set-bypass')?.addEventListener('change', (e) => handleSettingChange('bypassRu', e.target.checked));
  document.getElementById('set-killswitch')?.addEventListener('change', (e) => {
    void setKillSwitchEnabled(e.target.checked === true);
  });
  void refreshKillSwitchStatus();
  void refreshServiceStatus();
  setInterval(() => {
    if (!document.hidden) {
      void refreshKillSwitchStatus();
      void refreshServiceStatus();
    }
  }, 6000);
  document.getElementById('set-dns-mode')?.addEventListener('change', e => handleSettingChange('dnsMode', e.target.value));

  // Language buttons
  document.querySelectorAll('.lang-btn').forEach(btn => {
    btn.addEventListener('click', () => {
      const lang = btn.dataset.lang;
      handleSettingChange('language', lang);
    });
  });

  // Server search filter
  document.getElementById('server-search-input')?.addEventListener('input', (e) => {
    filterServers(e.target.value);
  });

  document.addEventListener('keydown', handleModalKeyboard);
  // Modal close buttons
  document.querySelectorAll('[data-close-modal]').forEach(btn => {
    btn.addEventListener('click', () => closeModal(btn.dataset.closeModal));
  });

  // FAQ accordion toggles
  document.querySelectorAll('.faq-item-toggle').forEach(btn => {
    btn.addEventListener('click', () => {
      const selectedIndex = Number(btn.dataset.faqIndex);
      if (Number.isSafeInteger(selectedIndex) && selectedIndex >= 0) {
        setFaqExpandedIndex(selectedIndex);
      }
    });
  });
}

