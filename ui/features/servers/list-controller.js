/* Server list rendering, account-safe selection and automatic failover. */
(function (root) {
  'use strict';

  function create(dependencies) {
    const state = dependencies.state;
    const document = dependencies.document || root.document;
    const uiText = dependencies.uiText;
    const effectiveLanguage = dependencies.effectiveLanguage;
    const showToast = dependencies.showToast;
    const invoke = dependencies.invoke;
    const switchTab = dependencies.switchTab;
    const toggleVpn = dependencies.toggleVpn;
    const autoReconnectController = dependencies.autoReconnectController;
    const updateVpnUi = dependencies.updateVpnUi;
    const syncProfileButtons = dependencies.syncProfileButtons;
    const COUNTRY_PROFILES = dependencies.countryProfiles;
    const MOBILE_PROFILE = dependencies.mobileProfile;
    const serverSelection = dependencies.selection;
    const I18N = dependencies.translations;
    const automaticServerSubtitle = dependencies.automaticServerSubtitle;
    const serverDisplayName = dependencies.serverDisplayName;
    const serverProtocolLabel = dependencies.serverProtocolLabel;
    const serverTransportLabel = dependencies.serverTransportLabel;
    const friendlyServerLabel = dependencies.friendlyServerLabel;
    const serverLatencyPresentation = dependencies.serverLatencyPresentation;
    const applyCountryFlag = dependencies.applyCountryFlag;
    const loadAvailableServers = dependencies.loadAvailableServers;
    const desktopServers = serverSelection.desktopServers;
    const mobileCandidates = serverSelection.mobileCandidates;
    const rankCandidates = serverSelection.rankCandidates;
    const countryProfileServer = profile => serverSelection.countryProfileServer(profile, state.servers);
    const AUTOMATIC_MEASUREMENT_TTL_MS = 10 * 60 * 1000;
    let serverLatencyAutoAttemptAt = 0;

function renderServersList(filter = state.serverSearchQuery) {
  const autoSubtitle = document.querySelector('#recommended-server-auto .rec-server-info span');
  if (autoSubtitle) autoSubtitle.textContent = automaticServerSubtitle();
  const mobileSubtitle = document.querySelector('#recommended-server-mobile .rec-server-info span');
  if (mobileSubtitle) {
    const best = mobileCandidates(state.servers)[0];
    const name = best
      ? (friendlyServerLabel(effectiveLanguage() === 'en' ? best.name_en : best.name)
        || (effectiveLanguage() === 'en' ? best.country_en : best.country) || '')
      : '';
    mobileSubtitle.textContent = name
      ? uiText(`Выбран сервер: ${name}`, `Selected server: ${name}`)
      : uiText('Устойчивее при раздаче с телефона', 'Steadier when tethering from a phone');
  }
  syncProfileButtons();
  const container = document.getElementById('servers-dynamic-list');
  if (!container) return;
  const progress = document.getElementById('server-latency-progress');
  if (progress) {
    const checking = state.servers.filter(s => Number(s?.ping) === -3).length;
    const queued = state.servers.filter(s => Number(s?.ping) === -4).length;
    progress.classList.toggle('hidden', !checking && !queued);
    progress.textContent = checking || queued ? uiText(`Проверяем: ${checking} · в очереди: ${queued}`, `Checking: ${checking} · queued: ${queued}`) : '';
  }
  container.replaceChildren();
  const q = String(filter ?? '').toLocaleLowerCase().trim();
  // Known popular countries come first; every other country returned by the
  // catalog is appended so no paid location is hidden from the list.
  const knownCodes = new Set(COUNTRY_PROFILES.map(profile => profile.code));
  const extraProfiles = [];
  const seenCodes = new Set();
  for (const server of desktopServers(state.servers)) {
    const code = String(server.country_code || '').trim().toUpperCase();
    if (!/^[A-Z]{2}$/.test(code) || knownCodes.has(code) || seenCodes.has(code)) continue;
    seenCodes.add(code);
    extraProfiles.push({
      code,
      name: server.country || server.name || code,
      name_en: server.country_en || server.name_en || server.country || code
    });
  }
  const list = [...COUNTRY_PROFILES, ...extraProfiles]
    .map(countryProfileServer)
    .filter(Boolean)
    .filter(s => !q || [s.name, s.name_en, s.country, s.country_en, s.city, s.city_en]
      .some(value => String(value || '').toLocaleLowerCase().includes(q)));
  if (!list.length) {
    const empty = document.createElement('p');
    empty.className = 'server-empty-message';
    empty.textContent = uiText('Доступных серверов нет. Проверьте подписку и соединение.',
      'No servers available. Check your subscription and connection.');
    container.appendChild(empty);
    return;
  }
  list.forEach(srv => {
    const isSel = state.selectedServer.code === srv.code;
    const card = document.createElement('button');
    card.type = 'button';
    card.className = `glass-card server-stack-item ${isSel ? 'selected' : ''}`;
    card.disabled = srv.supported === false;
    card.setAttribute('aria-pressed', String(isSel));
    card.dataset.code = srv.code;
    const flag = document.createElement('span');
    flag.className = 'server-item-flag';
    applyCountryFlag(flag, srv);
    const details = document.createElement('div');
    details.className = 'server-item-text';
    const title = document.createElement('strong');
    title.textContent = serverDisplayName(srv);
    const subtitle = document.createElement('span');
    subtitle.textContent = srv.supported === false ?
      uiText('Этот протокол пока не поддерживается', 'This protocol is not yet supported') :
      ((effectiveLanguage() === 'en' ? srv.city_en : srv.city) ||
        uiText('Основной сервер', 'Main server'));
    details.append(title, subtitle);
    const ping = document.createElement('span');
    const latencyInfo = serverLatencyPresentation(srv);
    ping.className = `server-latency-label ${latencyInfo.tone}`;
    ping.textContent = latencyInfo.label;
    ping.title = latencyInfo.title;
    ping.setAttribute('aria-label', latencyInfo.aria);
    const latencyDot = document.createElement('span');
    latencyDot.className = `server-latency-dot ${latencyInfo.tone}`;
    latencyDot.setAttribute('aria-hidden', 'true');
    const protocol = document.createElement('span');
    const security = String(srv.security || '').toLowerCase();
    const isHysteria = String(srv.protocol || '').toLowerCase() === 'hysteria2' || String(srv.protocol || '').toLowerCase() === 'hy2';
    protocol.className = `server-protocol-badge ${isHysteria ? 'hysteria' : security === 'reality' ? 'reality' : 'other'}`;
    protocol.textContent = serverProtocolLabel(srv);
    const transport = serverTransportLabel(srv);
    const transportBadge = document.createElement('span');
    if (transport) {
      transportBadge.className = 'server-transport-badge';
      transportBadge.textContent = transport;
    }
    const meta = document.createElement('span');
    meta.className = 'server-item-meta';
    meta.append(protocol);
    if (transport) meta.append(transportBadge);
    meta.append(latencyDot, ping);
    const dot = document.createElement('span');
    dot.className = 'radio-selection-dot';
    details.append(meta);
    card.append(flag, details, dot);
    card.setAttribute('aria-label', `${serverDisplayName(srv)}, ${protocol.textContent}, ${transport || ''}, ${latencyInfo.label}`);
    card.addEventListener('click', () => void selectServer(srv));
    container.appendChild(card);
  });
}

// Android reconnects when a different server is selected during an active
// session. Keep the displayed endpoint tied to the actual tunnel: stop first,
// persist the selection, then establish and verify the new session.
async function selectServer(server) {
  if (state.connectionBusy || state.serverSwitchBusy) {
    showToast(uiText('Дождитесь завершения подключения.', 'Wait for the VPN operation to finish.'), true);
    return;
  }
  if (server.code !== 'auto' && server.supported === false) return;
  if (server.code === state.selectedServer.code) {
    switchTab('tab-home');
    return;
  }
  if (autoReconnectController.active) {
    autoReconnectController.cancel('server-selection');
    state.autoReconnectPending = false;
    state.connectionError = uiText(I18N.ru.auto_reconnect_manual, I18N.en.auto_reconnect_manual);
  }
  const previous = state.selectedServer;
  const wasConnected = state.vpnConnected;
  const shouldRestoreConnection = wasConnected;
  const epoch = state.sessionEpoch;
  state.serverSwitchBusy = true;
  try {
    if (shouldRestoreConnection) {
      await toggleVpn(true);
      if (state.vpnConnected) return; // Native stop failed; keep the old endpoint.
    }
    await invoke('save_setting', { key: 'selectedServerCode', value: server.code });
    if (epoch !== state.sessionEpoch) return;
    state.preferredServerCode = server.code;
    state.selectedServer = server;
    state.autoSelectedServer = null;
    syncProfileButtons();
    renderServersList();
    updateVpnUi();
    switchTab('tab-home');
    if (shouldRestoreConnection && epoch === state.sessionEpoch) await toggleVpn(true);
    if (state.vpnConnected || !shouldRestoreConnection) {
      showToast(uiText('Выбран сервер: ', 'Server selected: ') + serverDisplayName(server));
    }
  } catch (error) {
    showToast(uiText('Не удалось сменить сервер. Настройка не сохранена.',
      'Could not switch servers. Selection was not saved.'), true);
    if (epoch === state.sessionEpoch && shouldRestoreConnection && !state.vpnConnected &&
        state.selectedServer === previous) {
      await toggleVpn(true); // Restore the previous active endpoint when possible.
    }
  } finally {
    state.serverSwitchBusy = false;
    // Re-enable the main connect control after a completed or failed switch.
    updateVpnUi();
  }
}

function automaticServerProtocolRank(server) {
  return serverSelection.automaticServerProtocolRank(server);
}

function automaticServerCandidates(servers) {
  const supported = desktopServers(servers)
    .filter(server => server && Number(server.ping) !== -2);
  return rankCandidates(supported);
}

// Connection fallback must still work when every latency probe failed. The
// measured-success list is tried first, then nodes whose probe failed, so an
// all-“could not measure” catalog no longer disables automatic failover.
function automaticFallbackCandidates(servers) {
  const usable = desktopServers(servers)
    .filter(server => server && ![-3, -4].includes(Number(server.ping)));
  const measured = usable
    .filter(serverHasFreshMeasurement)
    .sort((a, b) => Number(a.ping) - Number(b.ping) ||
      automaticServerProtocolRank(a) - automaticServerProtocolRank(b));
  const unverified = usable
    .filter(server => !measured.includes(server))
    .sort((a, b) => automaticServerProtocolRank(a) - automaticServerProtocolRank(b));
  return [...measured, ...unverified];
}

// Rank only measurements made through the selected outbound protocol. This
// keeps automatic selection comparable across VLESS and Hysteria 2. When no
// completed measurement exists the caller falls back to the protocol-ranked
// catalog candidate instead of sending an unqualified backend auto request.
function chooseAutomaticServer(servers) {
  const measured = automaticServerCandidates(servers).filter(serverHasFreshMeasurement);
  return serverSelection.pickBalancedServer(measured, state.installSeed);
}

// Select from the fastest measured cluster when one is available. If every
// probe is unknown or stale, balance the healthy fallback catalog by country
// and load instead of assigning every installation the same first node.
function chooseBalancedServer(servers) {
  const candidates = (Array.isArray(servers) ? servers : [])
    .filter(server => server && server.supported !== false &&
      ![-3, -4].includes(Number(server.ping)));
  const measured = candidates.filter(serverHasFreshMeasurement);
  return serverSelection.pickBalancedServer(
    measured.length ? measured : candidates,
    state.installSeed
  );
}

// Only a measurement taken inside the native cache window may rank automatic
// selection; anything older is treated like an unmeasured candidate.
function serverHasFreshMeasurement(server) {
  if (!server || !['tcp_rtt', 'vpn_https'].includes(server.ping_method) ||
      !(Number(server.ping) > 0)) return false;
  const measuredAt = Number(state.measurementsAt || 0);
  // Zero means the age is unknown (for example a catalog restored without a
  // load timestamp); do not discard a usable measurement in that case.
  return measuredAt === 0 || Date.now() - measuredAt < AUTOMATIC_MEASUREMENT_TTL_MS;
}

function isRetryableAutomaticServerFailure(error) {
  const message = String(typeof error === 'string' ? error : error?.message || '');
  return /Выбранный сервер не передал проверочный HTTPS-запрос|VPN не передаёт трафик \(server_unreachable\)|Сервер отвечает, но интернет через него не идёт|VPN остановился сразу после запуска|Windows не применила маршруты VPN|Xray завершился во время локальной проверки|Xray не открыл локальный порт проверки|Ошибка конфигурации Xray|Сервер вернул|Сервер не вернул|Сервер использует|Некорректные параметры Hysteria/i.test(message);
}

// Automatic selection must also fail over when no latency result pinned a
// node. Before this guard, an unmeasured "auto" attempt got exactly one try
// and an auto-assigned dead server surfaced as a dead end.
async function startVpnWithAutomaticFallback(code) {
  try {
    return await invoke('vpn_start', { nodeCode: code });
  } catch (firstError) {
    // Отмена — решение пользователя, а не повод пробовать другие страны.
    if (state.cancelRequested ||
        !['auto', MOBILE_PROFILE].includes(state.selectedServer.code) ||
        !isRetryableAutomaticServerFailure(firstError)) {
      throw firstError;
    }
    const attempted = new Set(code ? [code] : []);
    const pool = state.selectedServer.code === MOBILE_PROFILE
      ? [...mobileCandidates(state.servers), ...automaticFallbackCandidates(state.servers)]
      : automaticFallbackCandidates(state.servers);
    const fallbacks = pool
      .filter(server => !attempted.has(server.code))
      .slice(0, 2);
    let lastError = firstError;
    for (const fallback of fallbacks) {
      state.autoSelectedServer = fallback;
      updateVpnUi();
      showToast(uiText(`Сервер не ответил. Проверяем ${serverDisplayName(fallback)}…`,
        `The server did not respond. Trying ${serverDisplayName(fallback)}…`));
      try {
        return await invoke('vpn_start', { nodeCode: fallback.code });
      } catch (error) {
        lastError = error;
        // A probe/route failure is not fixed by another catalog entry.
        if (!isRetryableAutomaticServerFailure(error)) break;
      }
    }
    throw lastError;
  }
}

function autoMeasureServerLatencyIfNeeded() {
  if (state.vpnConnected || state.connectionBusy || state.serverSwitchBusy || state.latencyRefreshing) return;
  if (!state.servers.length) return;
  if (state.servers.some(server => serverHasFreshMeasurement(server) || [-3, -4].includes(Number(server.ping)))) return;
  const now = Date.now();
  if (now - serverLatencyAutoAttemptAt < 120000) return;
  serverLatencyAutoAttemptAt = now;
  void loadAvailableServers({ forceProbe: true });
}

function filterServers(query) {
  state.serverSearchQuery = String(query ?? '');
  renderServersList();
}

    return Object.freeze({
      renderServersList,
      selectServer,
      automaticServerProtocolRank,
      automaticServerCandidates,
      automaticFallbackCandidates,
      chooseAutomaticServer,
      chooseBalancedServer,
      serverHasFreshMeasurement,
      isRetryableAutomaticServerFailure,
      startVpnWithAutomaticFallback,
      autoMeasureServerLatencyIfNeeded,
      filterServers
    });
  }

  root.ByMeVPNServerListController = Object.freeze({ create });
})(window);
