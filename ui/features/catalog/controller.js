/* Authenticated server and tariff catalog controller. */
(function (root) {
  'use strict';

  function create(dependencies) {
    const state = dependencies.state;
    const invoke = dependencies.invoke;
    const uiText = dependencies.uiText;
    const showToast = dependencies.showToast;
    const updatePricingMatrixUi = dependencies.updatePricingMatrixUi;
    const profileSelection = dependencies.profileSelection;
    const chooseAutomaticServer = dependencies.chooseAutomaticServer;
    const syncProfileButtons = dependencies.syncProfileButtons;
    const renderServersList = dependencies.renderServersList;
    const updateVpnUi = dependencies.updateVpnUi;
    const subscriptionExpired = dependencies.subscriptionExpired;
    const storage = dependencies.storage || root.localStorage;
    const setTimeoutFn = dependencies.setTimeout || root.setTimeout.bind(root);
    const clearTimeoutFn = dependencies.clearTimeout || root.clearTimeout.bind(root);
    const SERVER_CATALOG_RETRY_DELAYS_MS = [8_000, 30_000];
    const SERVER_CATALOG_CACHE_KEY = 'bymevpn.server-catalog.v1';
    const SERVER_CATALOG_FIELDS = [
      'name', 'name_en', 'country', 'country_en', 'country_code', 'city', 'city_en', 'flag',
      'protocol', 'security'
    ];
    const VERIFIED_PLAN_TYPES = root.ByMeVPNBillingPresentation.planTypes;
    const PRICING_MATRIX = { 2: {}, 5: {}, 10: {} };
    let serverCatalogInFlight = null;
    let serverCatalogRetryTimer = null;
    let serverCatalogRetryAttempt = 0;
    let serverCatalogRetryOwner = null;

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
    const preferred = state.servers.find(s => s.code === state.preferredServerCode && s.supported !== false) ||
      profileSelection(state.preferredServerCode);
    // Never relabel a live tunnel when the server catalog refreshes.
    // The selected endpoint changes only after a successful stop/switch flow.
    if (!state.vpnConnected && !state.connectionBusy) {
      state.selectedServer = preferred || {
        code: 'auto', name: 'Автоматически', country: '', flag: '🌐', ping: 0
      };
      state.autoSelectedServer = state.selectedServer.code === 'auto'
        ? chooseAutomaticServer(state.servers) : null;
    }
    syncProfileButtons();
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
      const preferred = state.servers.find(s => s.code === state.preferredServerCode && s.supported !== false) ||
        profileSelection(state.preferredServerCode);
      state.selectedServer = preferred || {
        code: 'auto', name: 'Автоматически', country: '', flag: '🌐', ping: 0
      };
      state.autoSelectedServer = state.selectedServer.code === 'auto'
        ? chooseAutomaticServer(state.servers) : null;
    }
    syncProfileButtons();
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

function sanitizeCachedServerCatalog(value, fresh = false) {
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
    // A fresh measurement (Android: 10 minute cache window) stays visible;
    // an old catalog never presents stale latency as current.
    safe.ping = 0;
    safe.rtt_ms = 0;
    if (fresh) {
      for (const field of ['ping', 'rtt_ms', 'rtt_min_ms', 'rtt_max_ms', 'rtt_loss_percent']) {
        const number = Number(server[field]);
        if (Number.isFinite(number) && Math.abs(number) <= 100000) safe[field] = number;
      }
    }
    return [safe];
  });
}

function readServerCatalogCache() {
  try {
    const cached = JSON.parse(localStorage.getItem(SERVER_CATALOG_CACHE_KEY) || 'null');
    const savedAt = Number(cached?.savedAt || 0);
    const age = Date.now() - savedAt;
    const fresh = !Array.isArray(cached) && savedAt > 0 && age >= 0 && age < 10 * 60 * 1000;
    return sanitizeCachedServerCatalog(Array.isArray(cached) ? cached : cached?.servers, fresh);
  } catch (_) {
    return [];
  }
}

function saveServerCatalogCache(servers) {
  try {
    const safe = sanitizeCachedServerCatalog(servers, true);
    if (safe.length) localStorage.setItem(SERVER_CATALOG_CACHE_KEY, JSON.stringify({ savedAt: Date.now(), servers: safe }));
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

// Exact Android V2 device-scoped SKUs are defined by the billing domain module.
const VERIFIED_PLAN_TYPES = window.ByMeVPNBillingPresentation.planTypes;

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

    return Object.freeze({
      loadAvailableServers,
      loadServerCatalogOnce: loadAvailableServersOnce,
      clearServerCatalogRetry,
      scheduleServerCatalogRetry,
      fetchServerCatalog,
      serverCatalogErrorMessage,
      sanitizeCachedServerCatalog,
      readServerCatalogCache,
      saveServerCatalogCache,
      loadPricingCatalog,
      pricingCatalogErrorMessage,
      pricingMatrix: PRICING_MATRIX,
      get serverCatalogRetryTimer() { return serverCatalogRetryTimer; }
    });
  }

  root.ByMeVPNCatalogController = Object.freeze({ create });
})(window);
