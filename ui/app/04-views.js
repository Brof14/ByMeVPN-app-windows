'use strict';

// UI Updaters
function updateVpnUi() {
  const isConn = state.vpnConnected;
  const latencyButton = document.getElementById('btn-measure-server-latency');
  if (latencyButton) {
    latencyButton.disabled = state.latencyRefreshing || state.connectionBusy || state.serverSwitchBusy;
    latencyButton.setAttribute('aria-busy', String(state.latencyRefreshing));
    const label = latencyButton.querySelector('[data-latency-label]');
    if (label) label.textContent = state.latencyRefreshing
      ? uiText(I18N.ru.server_latency_checking, I18N.en.server_latency_checking)
      : uiText(I18N.ru.server_measure_latency, I18N.en.server_measure_latency);
  }
  const sub = state.subscription;
  const accessUnknown = !sub || sub.status === 'unknown' || subscriptionExpired(sub);
  const hasPlan = sub && ['active', 'trial', 'grace'].includes(sub.status) && !accessUnknown;
  const showNoPlan = !hasPlan || state.trialBusy;

  const noPlanBox = document.getElementById('home-state-no-plan');
  const connectedBox = document.getElementById('home-state-connected');
  const disconnectedBox = document.getElementById('home-state-disconnected');
  const activePill = document.getElementById('vpn-active-pill');
  // The notice only appears for a tunnel that carries no traffic at all — the
  // one state a customer cannot resolve on their own. Every other probe result
  // is an internal detail, so it never reaches the screen.
  const proof = state.metrics?.proof || 'probe_unavailable';
  const verificationNotice = document.getElementById('home-verification-notice');
  verificationNotice?.classList?.toggle(
    'hidden', !isConn || !['tun_no_traffic', 'server_unreachable'].includes(proof)
  );
  const verificationMessage = verificationNotice?.querySelector('p');
  if (verificationMessage) verificationMessage.textContent = proof === 'server_unreachable'
    ? uiText(
      'VPN подключён, но сервер не отвечает. Выберите другую страну или проверьте соединение.',
      'The VPN is connected, but the server is not responding. Select another location or check your connection.'
    )
    : uiText(
      'VPN подключён, но сайты не открываются. Проверьте соединение или выберите другую страну.',
      'The VPN is connected, but websites are not loading. Check your connection or select another location.'
    );
  const sharedDock = document.getElementById('home-shared-dock');
  sharedDock?.classList?.toggle('hidden', showNoPlan || accessUnknown);
  const showConnectionRetry = !isConn && hasPlan && !accessUnknown && !!state.connectionError;
  document.getElementById('btn-toggle-vpn')?.classList?.toggle('hidden', !accessUnknown && !showConnectionRetry);
  updateNoPlanPresentation();

  if (isConn) {
    noPlanBox?.classList.add('hidden');
    connectedBox?.classList.remove('hidden');
    disconnectedBox?.classList.add('hidden');
    activePill?.classList.toggle('hidden', state.connectionBusy || state.vpnPhase === 'disconnecting');
    const verificationMark = document.querySelector('#home-state-connected .status-check-icon');
    if (verificationMark) {
      verificationMark.textContent = '✓';
      verificationMark.classList.remove('verification-pending');
    }
    const heading = document.querySelector('#home-state-connected .status-title-text');
    if (heading) heading.textContent = state.vpnPhase === 'disconnecting'
      ? uiText('Отключаем VPN…', 'Disconnecting VPN…')
      // Как подключились — так и пишем. Внутренние проверки выхода клиенту
      // ничего не объясняют, а недоступный проверяющий сервис не делает
      // рабочий туннель ошибкой.
      : uiText('VPN подключён', 'VPN connected');
    const description = document.querySelector('#home-state-connected [data-i18n="conn_secured"]');
    if (description) description.textContent = state.vpnPhase === 'disconnecting'
      ? uiText('Завершаем соединение…', 'Closing the connection…')
      : proof === 'tun_no_traffic'
        ? uiText('Сайты не открываются. Попробуйте другую страну.', 'Sites do not load. Try another country.')
        : proof === 'server_unreachable'
          ? uiText('Сервер не отвечает. Попробуйте другую страну.', 'The server is not responding. Try another location.')
          : uiText('Соединение установлено', 'Connection established');
  } else if (showNoPlan) {
    // Android keeps missing, unknown, and expired access in the same recovery
    // card; the primary action changes to a status check when access is unknown.
    noPlanBox?.classList.remove('hidden');
    connectedBox?.classList.add('hidden');
    disconnectedBox?.classList.add('hidden');
    activePill?.classList.add('hidden');
  } else {
    // Has active plan, disconnected
    const heading = document.querySelector('#home-state-disconnected .status-title-text');
    if (heading) heading.textContent = state.vpnPhase === 'reconnecting'
      ? uiText('Сервер перестал работать', 'The server stopped responding')
      : state.vpnPhase === 'disconnecting'
        ? uiText('Отключаем VPN', 'Disconnecting VPN')
      : state.vpnPhase === 'connecting'
        ? (state.cancelRequested
          ? uiText('Отмена…', 'Canceling…')
          : uiText('Подключение…', 'Connecting…'))
      : state.connectionError
        ? uiText('Не удалось подключиться', 'Could not connect')
      : uiText('VPN выключен', 'VPN off');
    noPlanBox?.classList.add('hidden');
    connectedBox?.classList.add('hidden');
    disconnectedBox?.classList.remove('hidden');
    activePill?.classList.add('hidden');

    const desc = document.getElementById('home-off-desc');
    const btn = document.getElementById('vpn-btn-text');
    const promoBox = document.querySelector('.promo-trial-box');
    const ringOff = document.getElementById('vpn-power-ring-off');

    if (desc) desc.textContent = state.cancelRequested
      ? uiText('Отменяем подключение…', 'Canceling the connection…')
      : state.vpnPhase === 'reconnecting' ?
      uiText('Подключаемся через другую страну…', 'Connecting through another country…') :
      state.vpnPhase === 'disconnecting' ?
        uiText('Останавливаем соединение…', 'Stopping the connection…') :
      state.vpnPhase === 'connecting' ?
        uiText('Нажмите ещё раз, чтобы отменить', 'Tap again to cancel') :
        uiText('Нажмите, чтобы подключиться', 'Click to connect');
    if (btn) btn.textContent = state.vpnPhase === 'reconnecting' ?
      uiText('Подключаемся...', 'Connecting...') : state.vpnPhase === 'connecting' ?
        uiText('Подключаемся...', 'Connecting...') : state.vpnPhase === 'disconnecting' ?
          uiText('Отключаем...', 'Disconnecting...') : state.connectionError ?
            uiText('Повторить', 'Try again') : uiText('Подключиться', 'Connect');
    ringOff?.classList.toggle('is-reconnecting', state.vpnPhase === 'reconnecting');
    ringOff?.classList.remove('ring-off');
    ringOff?.classList.add('ring-ready');
    promoBox?.classList.add('hidden');
  }

  const bypassStrip = document.getElementById('btn-toggle-bypass-quick');
  const bypassLabel = bypassStrip?.querySelector('[data-i18n="ru_bypass_label"]');
  if (bypassLabel) bypassLabel.textContent = state.settings.bypassRu
    ? uiText('Российские сайты напрямую', 'Russian sites routed directly')
    : uiText('Обход российских сайтов выключен', 'Direct Russian routing is off');
  bypassStrip?.setAttribute('aria-label', uiText('Настройки маршрутизации', 'Routing settings'));

  const connectionError = document.getElementById('home-connection-error');
  if (connectionError) {
    const showError = !isConn && hasPlan && !accessUnknown && !!state.connectionError;
    connectionError.textContent = showError ? state.connectionError : '';
    connectionError.classList.toggle('hidden', !showError);
    connectionError.classList.toggle('reconnecting', showError && state.vpnPhase === 'reconnecting');
    connectionError.setAttribute('role', state.vpnPhase === 'reconnecting' ? 'status' : 'alert');
  }

  // Android's error state offers the same support entry as its Support tab.
  const errorSupport = document.getElementById('home-error-support');
  if (errorSupport) {
    errorSupport.classList.toggle('hidden',
      !(!isConn && hasPlan && !accessUnknown && !!state.connectionError));
  }

  // Update Server info in card
  const s = state.selectedServer;
  const flagEl = document.getElementById('conn-flag-chip');
  const nameEl = document.getElementById('conn-location-name');
  const homeFlag = document.getElementById('home-server-flag');
  const homeCountry = document.getElementById('home-server-country');
  const homeCity = document.getElementById('home-server-city');
  const automaticConnected = isConn && s.code === 'auto' && !!state.metrics?.server_name;
  const automaticSubtitle = document.querySelector('#recommended-server-auto .rec-server-info span');
  if (automaticSubtitle) automaticSubtitle.textContent = automaticServerSubtitle();

  if (flagEl) flagEl.textContent = s.flag || '🌐';
  const friendlyAutoServer = friendlyServerLabel(state.metrics?.server_name);
  if (nameEl) nameEl.textContent = isConn && s.code === 'auto' && friendlyAutoServer ?
    friendlyAutoServer : (isConn && s.code === 'auto' && state.metrics?.country ? state.metrics.country : serverDisplayName(s));
  const cancelable = canCancelConnect();
  for (const id of ['vpn-power-ring', 'vpn-power-ring-off']) {
    const ring = document.getElementById(id);
    ring?.setAttribute('aria-busy', String(state.connectionBusy));
    ring?.setAttribute('aria-disabled', String(accessUnknown && !isConn));
    if (ring) {
      ring.setAttribute('aria-pressed', String(isConn));
      // A connect attempt stays pressable so it can be cancelled.
      ring.disabled = (state.connectionBusy && !cancelable) || (accessUnknown && !isConn);
      ring.classList.toggle('is-cancelling', state.cancelRequested);
      ring.setAttribute('aria-label', id === 'vpn-power-ring'
        ? uiText('Отключить VPN', 'Disconnect VPN')
        : cancelable ? uiText('Отменить подключение', 'Cancel connection')
        : uiText('Включить VPN', 'Connect VPN'));
    }
  }
  document.getElementById('btn-toggle-vpn')?.toggleAttribute('disabled', state.connectionBusy || state.serverSwitchBusy);
  // Android shows the outbound protocol and a connected marker under the
  // location name, so the card explains how the tunnel actually runs. In auto
  // mode the dock names the node the app would pick instead of saying only
  // "Automatic".
  const autoCandidate = s.code === 'auto'
    ? (state.autoSelectedServer
      || (state.servers.length ? chooseAutomaticServer(state.servers) : null)
      || (state.servers.length ? automaticFallbackCandidates(state.servers)[0] : null))
    : null;
  const cardServer = s.code === 'auto' ? (autoCandidate || null) : s;
  applyCountryFlag(homeFlag, cardServer || s);
  const englishLocale = effectiveLanguage() === 'en';
  if (homeCountry) homeCountry.textContent = s.code === 'auto' ?
    (automaticConnected && state.metrics?.country ? state.metrics.country
      : (cardServer ? ((englishLocale ? cardServer.country_en : cardServer.country) || serverDisplayName(cardServer)) : '')
      || uiText('Автоматически', 'Automatic')) :
    (englishLocale ? s.country_en : s.country) || serverDisplayName(s);
  if (homeCity) homeCity.textContent = s.code === 'auto' ?
    (automaticConnected
      ? (friendlyServerLabel(state.metrics.server_name) || state.metrics.country || '')
      : ((cardServer && (englishLocale ? cardServer.city_en : cardServer.city))
        || uiText('Автовыбор', 'Auto select'))) :
    ((englishLocale ? s.city_en : s.city) || '');

  const cardProtocol = cardServer && cardServer.code !== 'auto' ? serverProtocolLabel(cardServer) : '';
  const protocolBadge = document.getElementById('home-server-protocol');
  const statusRow = document.getElementById('home-server-status');
  const connectedLabel = document.getElementById('home-server-connected');
  if (protocolBadge) {
    protocolBadge.textContent = cardProtocol;
    const protocol = String(cardServer?.protocol || '').toLowerCase();
    const security = String(cardServer?.security || '').toLowerCase();
    const tone = protocol === 'hysteria2' || protocol === 'hy2' ? 'hysteria'
      : protocol === 'vless' && security === 'reality' ? 'reality' : 'other';
    protocolBadge.classList.remove('reality', 'hysteria', 'other');
    protocolBadge.classList.add(tone);
  }
  if (statusRow) statusRow.classList.toggle('hidden', !cardProtocol && !isConn);
  if (connectedLabel) connectedLabel.classList.toggle('hidden', !isConn);
  // Android shows the measured latency beside the protocol chip; a tunnel
  // measurement wins over the catalog probe because it is the live path.
  const pingBadge = document.getElementById('home-server-ping');
  if (pingBadge) {
    const tunnelPing = Number(state.metrics?.ping_ms) > 0 ? Math.round(Number(state.metrics.ping_ms)) : 0;
    const catalogPing = Number(cardServer?.ping) > 0 ? Math.round(Number(cardServer.ping)) : 0;
    const catalogRtt = Number(cardServer?.rtt_ms) > 0 ? Math.round(Number(cardServer.rtt_ms)) : 0;
    const pingMs = tunnelPing || catalogPing || catalogRtt;
    pingBadge.textContent = pingMs > 0 ? uiText(`${pingMs} мс`, `${pingMs} ms`) : '';
    pingBadge.classList.toggle('hidden', pingMs <= 0);
    // Green only for a genuinely local server: under 200 ms.
    pingBadge.classList.toggle('measured', pingMs > 0 && pingMs <= 200);
    pingBadge.classList.toggle('medium', pingMs > 200 && pingMs <= 350);
    pingBadge.classList.toggle('slow', pingMs > 350);
    // One status per row, like Android: latency replaces the word "Connected".
    if (pingMs > 0) connectedLabel?.classList.add('hidden');
  }
  const transportBadge = document.getElementById('home-server-transport');
  if (transportBadge) {
    const transportLabel = cardServer && cardServer.code !== 'auto' ? serverTransportLabel(cardServer) : '';
    transportBadge.textContent = transportLabel;
    transportBadge.classList.toggle('hidden', !transportLabel);
  }
  if (statusRow) statusRow.classList.toggle('hidden', !cardProtocol && !isConn && !(Number(cardServer?.ping) > 0 || Number(cardServer?.rtt_ms) > 0));
  const cardTitle = document.getElementById('home-server-card-title');
  if (cardTitle) cardTitle.textContent = state.connectionError && !isConn
    ? uiText('ВЫБРАННЫЙ СЕРВЕР', 'SELECTED SERVER')
    : uiText('МЕСТОПОЛОЖЕНИЕ', 'LOCATION');

  updateMetricsUi();
}

function updateMetricsUi() {
  const m = state.metrics;
  const downEl = document.getElementById('metric-download');
  const upEl = document.getElementById('metric-upload');
  const pingEl = document.getElementById('metric-ping');

  if (!state.vpnConnected) {
    if (downEl) downEl.textContent = '—';
    if (upEl) upEl.textContent = '—';
    if (pingEl) pingEl.textContent = '—';
    return;
  }

  if (downEl) downEl.textContent = m.download_mbps > 0 ? `${m.download_mbps.toFixed(1)} Mbps` : '—';
  if (upEl) upEl.textContent = m.upload_mbps > 0 ? `${m.upload_mbps.toFixed(1)} Mbps` : '—';
  if (pingEl) pingEl.textContent = m.ping_ms > 0 ? `${m.ping_ms} ms` : '—';
}

function updateUserUi() {
  if (!state.user) return;
  const nameEl = document.getElementById('acc-user-name');
  const emailEl = document.getElementById('acc-user-email');

  if (nameEl) nameEl.textContent = state.user.name || uiText('Пользователь', 'User');
  if (emailEl) emailEl.textContent = state.user.email || 'ByMeVPN User';
  const profileName = document.getElementById('account-settings-profile-name');
  const profileEmail = document.getElementById('account-settings-profile-email');
  if (profileName) profileName.textContent = state.user.name || uiText('Пользователь', 'User');
  if (profileEmail) profileEmail.textContent = state.user.email || 'ByMeVPN';
  const copyId = document.getElementById('btn-account-copy-id');
  if (copyId) copyId.disabled = !String(state.user.id ?? '').trim();
}

function renewalStatusPresentation(value) {
  if (value === true) return {
    label: uiText('Автопродление включено', 'Auto-renewal enabled'),
    short: uiText('Включено', 'Enabled'),
    badgeClass: 'badge-auto-renew'
  };
  if (value === false) return {
    label: uiText('Автопродление отключено', 'Auto-renewal disabled'),
    short: uiText('Отключено', 'Disabled'),
    badgeClass: 'renewal-status-neutral'
  };
  // Unknown is not an error, a failed payment, or proof of disabled renewal.
  return {
    label: uiText('Информация об автопродлении недоступна',
      'Auto-renewal information unavailable'),
    short: uiText('Информация недоступна', 'Information unavailable'),
    badgeClass: 'renewal-status-neutral'
  };
}

function renewalPagePresentation(checked, refreshing, enabled, canEnable) {
  const status = refreshing ? uiText('Проверяем…', 'Checking…')
    : !checked ? uiText('Не удалось проверить', 'Could not check')
      : enabled === true ? uiText('Включено', 'On')
        : enabled === false ? uiText('Отключено', 'Off')
          : uiText('Не удалось проверить', 'Could not check');
  return {
    statusLine: `${uiText('Статус:', 'Status:')} ${status}`,
    showCancel: checked && enabled === true,
    showEnable: checked && enabled === false && canEnable === true,
    showTelegram: checked && enabled === false && canEnable === false,
    showSavedMethodHint: checked && enabled === false && canEnable === false,
    refreshLabel: refreshing ? uiText('Обновляем…', 'Refreshing…')
      : uiText('Обновить статус', 'Refresh status')
  };
}

function updateRenewalUi() {
  const enabled = state.renewalChecked ? state.subscription?.auto_renew : null;
  const presentation = renewalPagePresentation(
    state.renewalChecked,
    state.renewalRefreshing,
    enabled,
    state.renewalCanEnable
  );
  const status = document.getElementById('renewal-status-line');
  const cancel = document.getElementById('btn-renewal-cancel');
  const enable = document.getElementById('btn-renewal-enable');
  const telegram = document.getElementById('btn-renewal-telegram');
  const savedMethodHint = document.getElementById('renewal-saved-method-hint');
  const refresh = document.getElementById('btn-renewal-refresh');
  if (status) status.textContent = presentation.statusLine;
  if (cancel) {
    cancel.classList.toggle('hidden', !presentation.showCancel);
    cancel.disabled = state.renewalBusy;
  }
  if (enable) {
    enable.classList.toggle('hidden', !presentation.showEnable);
    enable.disabled = state.renewalBusy;
  }
  if (telegram) {
    telegram.classList.toggle('hidden', !presentation.showTelegram);
    telegram.disabled = state.renewalBusy;
  }
  savedMethodHint?.classList?.toggle('hidden', !presentation.showSavedMethodHint);
  if (refresh) {
    refresh.textContent = presentation.refreshLabel;
    refresh.disabled = state.renewalBusy;
  }
}

async function refreshRenewal() {
  if (state.renewalBusy || !state.user) return;
  const epoch = state.sessionEpoch;
  state.renewalBusy = true;
  state.renewalRefreshing = true;
  state.renewalChecked = false;
  state.renewalGeneration = null;
  state.renewalCanEnable = false;
  updateSubscriptionUi();
  try {
    const result = await invoke('get_auto_renewal');
    if (epoch !== state.sessionEpoch) return;
    if (typeof result?.enabled !== 'boolean' || typeof result?.can_enable !== 'boolean' ||
        !Number.isSafeInteger(result?.generation)) throw new Error('Invalid renewal status');
    if (state.subscription) state.subscription.auto_renew = result.enabled;
    state.renewalCanEnable = result.can_enable && !result.enabled;
    state.renewalGeneration = result.generation;
    state.renewalChecked = true;
  } catch {
    if (epoch === state.sessionEpoch) {
      if (state.subscription) state.subscription.auto_renew = null;
      state.renewalCanEnable = false;
      state.renewalChecked = false;
    }
  } finally {
    state.renewalBusy = false;
    state.renewalRefreshing = false;
    updateSubscriptionUi();
  }
}

function confirmCancelRenewal() {
  if (state.renewalBusy || !state.renewalChecked || state.subscription?.auto_renew !== true) return;
  const epoch = state.sessionEpoch;
  const accountId = String(state.user?.id ?? '');
  const sameAccount = () => epoch === state.sessionEpoch &&
    String(state.user?.id ?? '') === accountId;
  const generation = state.renewalGeneration;
  showConfirm(
    uiText('Отключить автопродление?', 'Turn off auto-renewal?'),
    uiText('Следующего автоматического списания не будет. Оплаченный доступ сохранится до конца срока.', 'There will be no next automatic charge. Your paid access remains until expiry.'),
    async () => {
      if (!sameAccount() || state.renewalBusy) return;
      state.renewalBusy = true;
      updateSubscriptionUi();
      try {
        await invoke('cancel_auto_renewal', { generation });
        if (!sameAccount()) return;
        if (state.subscription) state.subscription.auto_renew = false;
        state.renewalCanEnable = false;
        state.renewalChecked = true;
        showToast(uiText('Автопродление отключено.', 'Auto-renewal is off.'));
      } catch {
        if (sameAccount()) {
          if (state.subscription) state.subscription.auto_renew = null;
          state.renewalCanEnable = false;
          state.renewalChecked = false;
        }
        showToast(uiText('Не удалось подтвердить отключение. Обновите статус.', 'Cancellation could not be confirmed. Refresh the status.'), true);
      } finally {
        state.renewalBusy = false;
        updateSubscriptionUi();
      }
    },
    uiText('Отключить', 'Turn off'),
    { keepOpenWhileBusy: true, busyLabel: '…' }
  );
}

function confirmEnableRenewal() {
  if (state.renewalBusy || !state.renewalChecked ||
      state.subscription?.auto_renew !== false || !state.renewalCanEnable) return;
  const epoch = state.sessionEpoch;
  const accountId = String(state.user?.id ?? '');
  const generation = state.renewalGeneration;
  const sameAccount = () => epoch === state.sessionEpoch &&
    String(state.user?.id ?? '') === accountId;
  showConfirm(
    uiText('Включить автопродление?', 'Enable auto-renewal?'),
    uiText(
      'Будут использованы только ранее сохранённый способ оплаты и данное вами согласие. Списание произойдёт при продлении подписки. Отключить можно в любой момент.',
      'Only your previously saved payment method and consent will be used. The charge is scheduled for subscription renewal. You can turn it off at any time.'
    ),
    async () => {
      if (!sameAccount() || state.renewalBusy || !state.renewalCanEnable) return;
      state.renewalBusy = true;
      let refreshAfterFailure = false;
      updateSubscriptionUi();
      try {
        await invoke('enable_auto_renewal', { generation });
        if (!sameAccount()) return;
        if (state.subscription) state.subscription.auto_renew = true;
        state.renewalCanEnable = false;
        state.renewalChecked = true;
        showToast(uiText('Автопродление включено.', 'Auto-renewal is on.'));
      } catch {
        if (sameAccount()) {
          if (state.subscription) state.subscription.auto_renew = null;
          state.renewalCanEnable = false;
          state.renewalChecked = false;
          refreshAfterFailure = true;
        }
        showToast(uiText('Не удалось подтвердить включение. Обновите статус.', 'Activation could not be confirmed. Refresh the status.'), true);
      } finally {
        state.renewalBusy = false;
        updateSubscriptionUi();
      }
      if (refreshAfterFailure && sameAccount()) void refreshRenewal();
    },
    uiText('Включить', 'Enable'),
    { keepOpenWhileBusy: true, busyLabel: '…' }
  );
}

async function openRenewalTelegram() {
  try {
    await invoke('open_external_url', { url: 'https://t.me/ByMeVPNbot' });
  } catch {
    showToast(uiText('Найдите @ByMeVPNbot в Telegram.', 'Find @ByMeVPNbot in Telegram.'), true);
  }
}

function updateSubscriptionUi() {
  const sub = state.subscription;
  const isUnknown = !sub || sub.status === 'unknown' || subscriptionExpired(sub);
  const hasPlan = sub && ['active', 'trial', 'grace'].includes(sub.status) && !isUnknown;

  const title = hasPlan
    ? (sub.plan_name || uiText('Подписка ByMeVPN', 'ByMeVPN subscription'))
    : isUnknown ? uiText('Проверяем подписку', 'Checking subscription')
      : uiText('Нет активной подписки', 'No active subscription');

  const expiry = hasPlan
    ? (sub.expires_at ? `${uiText('Действует до', 'Valid until')} ${sub.expires_at}` :
      uiText('Подписка активна', 'Subscription active'))
    : isUnknown ? uiText('Данные временно недоступны', 'Subscription status unavailable')
      : uiText('Подписка не оформлена', 'No subscription');

  const homeSubTitle = document.getElementById('home-sub-title');
  const homeSubExpiry = document.getElementById('home-sub-expiry');
  const homeSubBadge = document.getElementById('home-sub-badge');
  const accPlanName = document.getElementById('acc-plan-name');
  const accPlanValidity = document.getElementById('acc-plan-validity');
  const accPlanBadge = document.getElementById('acc-autorenew-badge');
  const accRenewBtn = document.getElementById('btn-acc-renew');

  // Android Home displays a compact access strip, not the pricing-plan name.
  if (homeSubTitle) homeSubTitle.textContent = hasPlan
    ? uiText('Подписка активна', 'Subscription active') : title;
  if (homeSubExpiry) {
    const remaining = subscriptionRemaining(sub);
    const days = Number.isFinite(remaining) && remaining > 0
      ? Math.ceil(remaining / 86400) : null;
    homeSubExpiry.textContent = hasPlan
      ? (days === null
        ? uiText('Срок подписки не подтверждён', 'Subscription duration not confirmed')
        : uiText(`Осталось ${days} дней`, `${days} days remaining`))
      : expiry;
  }
  if (homeSubBadge) {
    homeSubBadge.textContent = hasPlan ? uiText('Активна', 'Active') :
      isUnknown ? uiText('Неизвестно', 'Unknown') : uiText('Не активна', 'Inactive');
    homeSubBadge.className = hasPlan ? 'badge-active-mini' : 'badge-inactive';
  }

  // Android AccountScreen uses explicit active/inactive states, a large day count
  // and a lightweight profile chip; never claim a paid plan when status is unknown.
  document.getElementById('account-active-state')?.classList?.toggle('hidden', !hasPlan);
  document.getElementById('account-inactive-state')?.classList?.toggle('hidden', !!hasPlan);
  const statusPill = document.getElementById('acc-user-status-pill');
  if (statusPill) {
    statusPill.textContent = hasPlan ? uiText('Активен', 'Active')
      : isUnknown ? uiText('Проверяем', 'Checking') : uiText('Без подписки', 'No subscription');
    statusPill.className = hasPlan ? 'mobile-account-badge'
      : 'mobile-account-badge mobile-account-badge-inactive';
  }
  const remainingSeconds = subscriptionRemaining(sub);
  const remainingDays = remainingSeconds > 0 ? Math.ceil(remainingSeconds / 86400) : null;
  const remainingLabel = document.getElementById('acc-remaining-days');
  if (remainingLabel) remainingLabel.textContent = remainingDays == null ? '—' : String(remainingDays);
  document.getElementById('acc-days-suffix')?.classList?.toggle('hidden', remainingDays === null);
  const inactiveHeading = document.getElementById('acc-inactive-title');
  if (inactiveHeading) inactiveHeading.textContent = isUnknown
    ? uiText('Проверяем подписку', 'Checking subscription')
    : uiText('Подписка не активна', 'Subscription inactive');
  const inactiveTrial = document.getElementById('btn-account-trial');
  if (inactiveTrial) {
    inactiveTrial.disabled = sub?.trial_available !== true || state.trialBusy || isUnknown;
    inactiveTrial.classList?.toggle('hidden', sub?.trial_available !== true || isUnknown);
  }
  document.getElementById('btn-account-pricing')?.classList?.toggle('hidden', isUnknown);
  if (accPlanName) accPlanName.textContent = title;
  if (accPlanValidity) accPlanValidity.textContent = expiry;
  const renewal = renewalStatusPresentation(sub?.auto_renew);
  if (accPlanBadge) {
    accPlanBadge.textContent = renewal.label;
    // This badge was previously a hidden placeholder whose className
    // replacement accidentally exposed a red "unknown" warning on Account.
    accPlanBadge.className = hasPlan && typeof sub?.auto_renew === 'boolean'
      ? renewal.badgeClass : 'hidden';
  }

  if (accRenewBtn) {
    const renewText = accRenewBtn.querySelector?.('[data-i18n="renew"]') || accRenewBtn;
    renewText.textContent = hasPlan ? uiText('Продлить подписку', 'Renew subscription') :
      uiText('Оформить подписку', 'Subscribe');
  }

  updateRenewalUi();
  updateTrialScreen();
}

function updateDevicesUi() {
  const container = document.getElementById('acc-devices-list');
  const fullContainer = document.getElementById('devices-full-cards-list');
  const heroCurrent = document.getElementById('devices-hero-current');
  const heroMax = document.getElementById('devices-hero-max');
  const heroSlash = document.getElementById('devices-hero-slash');
  const progress = document.getElementById('devices-limit-progress');
  const progressFill = document.getElementById('devices-limit-progress-fill');
  const unavailableCard = document.getElementById('devices-unavailable-card');
  const retryButton = document.getElementById('btn-devices-retry');
  const retryLabel = document.getElementById('devices-retry-label');
  const currentStatus = document.getElementById('devices-current-status');
  const otherLabel = document.getElementById('devices-other-label');
  const emptyOther = document.getElementById('devices-empty-other');
  const ratioEl = document.getElementById('acc-devices-ratio');
  const sub = state.subscription;
  const maxDev = Number.isInteger(sub?.max_devices) && sub.max_devices > 0 ? sub.max_devices : null;
  const upgrade = document.getElementById('devices-upgrade-card');
  const devList = Array.isArray(state.devices) ? state.devices : [];
  const otherDevices = devList.filter(dev => dev?.is_current !== true);
  const loadingInitial = !state.devicesLoaded;
  const unavailable = state.devicesUnavailable || (state.devicesLoaded && !state.devicesSupported);
  const currentConfirmed = devList.some(dev => dev?.is_current === true);
  if (upgrade) upgrade.classList.toggle('hidden', !(sub && ['active', 'trial', 'grace'].includes(sub.status) && !subscriptionExpired(sub) && [2, 5].includes(maxDev)));
  const upgradeTitle = document.getElementById('devices-upgrade-title');
  const upgradeAtLimit = !unavailable && !loadingInitial && maxDev !== null && devList.length >= maxDev;
  if (upgradeTitle) upgradeTitle.textContent = upgradeAtLimit
    ? uiText(I18N.ru.devices_upgrade_limit_title, I18N.en.devices_upgrade_limit_title)
    : uiText(I18N.ru.devices_upgrade_needed_title, I18N.en.devices_upgrade_needed_title);

  if (ratioEl) {
    ratioEl.textContent = loadingInitial
      ? '…'
      : unavailable
        ? '—'
        : `${devList.length}${maxDev === null ? '' : ` / ${maxDev}`}`;
  }
  if (heroCurrent) heroCurrent.textContent = loadingInitial || unavailable ? '—' : String(devList.length);
  if (heroMax) {
    heroMax.textContent = maxDev === null ? '' : String(maxDev);
    heroMax.classList.toggle('hidden', maxDev === null);
  }
  heroSlash?.classList?.toggle('hidden', maxDev === null);

  const statHint = document.getElementById('devices-stat-hint');
  if (statHint) {
    statHint.textContent = loadingInitial
      ? uiText(I18N.ru.devices_loading_hint, I18N.en.devices_loading_hint)
      : unavailable
        ? uiText(I18N.ru.devices_hint_unavailable, I18N.en.devices_hint_unavailable)
        : maxDev === null
          ? devList.length === 0
            ? uiText(I18N.ru.devices_no_registered, I18N.en.devices_no_registered)
            : uiText(`Сейчас отображается ${devList.length} устройств.`, `${devList.length} devices are shown now.`)
          : uiText(`Подключено устройств · максимум ${maxDev}`, `Devices connected · up to ${maxDev}`);
  }

  const progressVisible = maxDev !== null && !loadingInitial && !unavailable;
  progress?.classList?.toggle('hidden', !progressVisible);
  if (progressVisible) {
    const percentage = Math.min(100, Math.round((devList.length / maxDev) * 100));
    if (progressFill?.style) progressFill.style.width = `${percentage}%`;
    progress?.setAttribute?.('aria-valuenow', String(percentage));
  }
  progress?.setAttribute?.('aria-label', uiText(I18N.ru.devices_progress_label, I18N.en.devices_progress_label));
  unavailableCard?.classList?.toggle('hidden', !unavailable);
  if (retryButton) retryButton.disabled = state.devicesRefreshing;
  if (retryLabel) retryLabel.textContent = state.devicesRefreshing
    ? uiText(I18N.ru.devices_retry_loading, I18N.en.devices_retry_loading)
    : uiText(I18N.ru.devices_retry, I18N.en.devices_retry);
  if (currentStatus) currentStatus.textContent = currentConfirmed
    ? uiText(I18N.ru.devices_current_confirmed, I18N.en.devices_current_confirmed)
    : uiText(I18N.ru.devices_current_pending, I18N.en.devices_current_pending);
  currentStatus?.setAttribute?.('data-confirmed', String(currentConfirmed));
  otherLabel?.classList?.toggle('hidden', otherDevices.length === 0);
  emptyOther?.classList?.toggle('hidden', unavailable || loadingInitial || otherDevices.length > 0);

  const createDeviceRow = (dev) => {
    const row = document.createElement('div');
    row.className = 'glass-card device-item-row';
    row.dataset.deviceId = dev.id || '';

    const model = dev.device_model || dev.platform || uiText('Устройство', 'Device');
    const deviceId = String(dev.id ?? '');
    const platform = (dev.platform || '').toLowerCase();
    const icon = platform.includes('android') || platform.includes('phone') || platform.includes('ios')
      ? '<svg class="byme-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="6" y="2.8" width="12" height="18.4" rx="2.2"/><path d="M10 5.8h4M11 18h2"/></svg>'
      : platform.includes('tv')
      ? '<svg class="byme-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="5" width="18" height="13" rx="2"/><path d="m8 2 4 3 4-3m-4 16v3m-4 0h8"/></svg>'
      : '<svg class="byme-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3.5" y="4" width="17" height="12" rx="1.8"/><path d="M2.5 20h19M9 16v2m6-2v2"/></svg>';

    row.innerHTML = `
      <div class="device-icon-box">${icon}</div>
      <div class="device-info-col">
        <strong>${escapeHtml(model)}</strong>
        <span class="device-last-seen">
          ${escapeHtml(dev.platform || uiText('Устройство', 'Device'))} · ${escapeHtml(dev.last_active || uiText('Недавно', 'Recently'))}
        </span>
      </div>
      ${deviceId ? `<button type="button" class="btn-remove-device" data-dev-id="${escapeHtml(deviceId)}">${uiText('Удалить', 'Remove')}</button>` : ''}
    `;

    const removeButton = row.querySelector('.btn-remove-device');
    if (removeButton) {
      removeButton.addEventListener('click', () => handleDeleteDevice(deviceId));
    }
    return row;
  };

  if (container) {
    container.innerHTML = '';
    otherDevices.forEach(dev => container.appendChild(createDeviceRow(dev)));
  }

  if (fullContainer) {
    fullContainer.innerHTML = '';
    otherDevices.forEach(dev => fullContainer.appendChild(createDeviceRow(dev)));
  }
}

async function handleDeleteDevice(deviceId) {
  if (!deviceId || state.deviceRemovalBusy) return;
  const epoch = state.sessionEpoch;
  const accountId = String(state.user?.id ?? '');
  if (!accountId) return;
  let generation;
  try {
    generation = await invoke('auth_session_generation');
    if (!Number.isSafeInteger(generation) || generation < 0) throw new Error('Invalid session');
  } catch {
    if (epoch === state.sessionEpoch && String(state.user?.id ?? '') === accountId) {
      showToast(uiText('Не удалось проверить сеанс. Повторите вход.', 'Could not verify your session. Sign in again.'), true);
    }
    return;
  }
  const sameAccount = () => epoch === state.sessionEpoch &&
    String(state.user?.id ?? '') === accountId;
  if (!sameAccount()) return;
  showConfirm(
    uiText('Удалить устройство?', 'Remove device?'),
    uiText('Устройство потеряет доступ к VPN. Продолжить?', 'This device will lose VPN access. Continue?'),
    async () => {
      if (!sameAccount() || state.deviceRemovalBusy) return;
      state.deviceRemovalBusy = true;
      try {
        await invoke('delete_device', { deviceId, generation });
        if (!sameAccount()) return;
        showToast(uiText('Устройство удалено', 'Device removed'));
        await refreshAccountSnapshot();
      } catch (err) {
        if (sameAccount()) showToast(typeof err === 'string' ? err : uiText('Не удалось удалить устройство', 'Could not remove device'), true);
      } finally {
        state.deviceRemovalBusy = false;
      }
    },
    uiText('Удалить', 'Remove'),
    { keepOpenWhileBusy: true, busyLabel: uiText('Удаляем…', 'Removing…') }
  );
}

function escapeHtml(str) {
  if (!str) return '';
  return String(str)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

// Pricing Matrix UI Calculation
function priceNoteForOffer(code, offer) {
  if (!offer || !Number.isFinite(offer.price) || offer.price <= 0 || !Number.isFinite(offer.days) || offer.days <= 0) return uiText('Тариф пока недоступен', 'Plan unavailable');
  // Android displays the server-confirmed price per 30 days, rounded up.
  const monthly = Math.ceil(offer.price * 30 / offer.days);
  const price = uiText(`${monthly} ₽`, `${monthly} RUB`);
  if (code === 'month') return uiText(`${price} за месяц`, `${price} per month`);
  const bonus = {quarter: 1, half_year: 2, year: 3}[code] || 0;
  return uiText(`${price} / месяц · 🎁 ${bonus} мес. в подарок`,
    `${price}/month · 🎁 ${bonus} bonus month(s)`);
}

function androidBestValuePlan(offers) {
  const codes = Object.keys(VERIFIED_PLAN_TYPES);
  const confirmed = codes.map(code => ({ code, offer: offers?.[code], terms: VERIFIED_PLAN_TYPES[code] }));
  if (confirmed.some(({ offer, terms }) => !offer || !Number.isSafeInteger(offer.price) || offer.price <= 0 || offer.days !== terms.days)) return null;
  return confirmed.reduce((best, current) =>
    current.offer.price / current.terms.days < best.offer.price / best.terms.days ? current : best
  ).code;
}

function pricingCatalogPresentation(appState, offers) {
  if (appState.pricingLoading) {
    return {
      message: appState.catalogReady
        ? uiText('Обновляем цены…', 'Updating prices…')
        : uiText('Загружаем тарифы…', 'Loading plans…'),
      retry: false
    };
  }
  if (appState.pricingLoadError) return { message: appState.pricingLoadError, retry: true };
  if (!appState.catalogReady || !Object.keys(offers || {}).length) {
    return {
      message: uiText('Тарифы для выбранного числа устройств пока недоступны.', 'Plans for the selected number of devices are not available yet.'),
      retry: true
    };
  }
  return { message: '', retry: false };
}

function updatePricingMatrixUi() {
  const dev = state.selectedDevicesCount || 2;
  const matrix = PRICING_MATRIX[dev] || {};
  const bestValue = state.catalogReady ? androidBestValuePlan(matrix) : null;
  const chosen = matrix[state.selectedPlanCode];
  const canPay = state.catalogReady && chosen?.purchaseEnabled === true && !state.paymentBusy;
  for (const id of ['btn-pay-yookassa', 'btn-paywall-yookassa-action']) {
    document.getElementById(id)?.toggleAttribute('disabled', !canPay);
  }
  document.querySelectorAll('.dev-seg-btn').forEach(btn => {
    const count = Number(btn.dataset.devices);
    btn.disabled = false;
    btn.classList.toggle('active', count === dev);
    btn.setAttribute('aria-pressed', String(count === dev));
  });
  for (const [code, priceId, noteId] of [
    ['month', 'price-month', 'days-month'],
    ['quarter', 'price-quarter', 'rate-quarter'],
    ['half_year', 'price-half_year', 'rate-half_year'],
    ['year', 'price-year', 'rate-year']
  ]) {
    const offer = state.catalogReady ? matrix[code] : null;
    const price = document.getElementById(priceId);
    const note = document.getElementById(noteId);
    if (price) price.textContent = offer ? offer.price + ' ₽' : '—';
    if (note) note.textContent = priceNoteForOffer(code, offer);
  }
  document.querySelectorAll('.tariff-card[data-plan]').forEach(card => {
    const offer = state.catalogReady ? matrix[card.dataset.plan] : null;
    const selected = card.dataset.plan === state.selectedPlanCode;
    const isBestValue = card.dataset.plan === bestValue;
    card.classList.toggle('selected', selected);
    card.classList.toggle('unavailable', !offer);
    card.classList.toggle('best-value', isBestValue);
    card.querySelector('.best-badge-crown')?.classList?.toggle('hidden', !isBestValue);
    card.setAttribute('aria-disabled', 'false');
    card.setAttribute('aria-pressed', String(selected));
    card.tabIndex = 0;
  });
  const priceLabel = document.getElementById('pricing-selected-plan-price');
  const titleLabel = document.getElementById('pricing-selected-plan-title');
  const planNote = document.getElementById('pricing-selected-plan-note');
  const payButton = document.getElementById('btn-pay-yookassa');
  const catalogStatus = pricingCatalogPresentation(state, matrix);
  const catalogStatusNode = document.getElementById('pricing-catalog-status');
  const catalogMessageNode = document.getElementById('pricing-catalog-message');
  const catalogRetryNode = document.getElementById('btn-pricing-retry');
  if (catalogStatusNode) catalogStatusNode.classList.toggle('hidden', !catalogStatus.message);
  if (catalogMessageNode) catalogMessageNode.textContent = catalogStatus.message;
  if (catalogRetryNode) catalogRetryNode.classList.toggle('hidden', !catalogStatus.retry);
  const confirmedChosen = state.catalogReady ? chosen : null;
  if (priceLabel) priceLabel.textContent = confirmedChosen
    ? `${confirmedChosen.price} ₽`
    : uiText('Цена не подтверждена', 'Price not confirmed');
  if (titleLabel) titleLabel.textContent = uiText('К оплате сейчас', 'Amount due');
  if (planNote) {
    const months = VERIFIED_PLAN_TYPES[state.selectedPlanCode]?.months || 1;
    planNote.textContent = confirmedChosen
      ? uiText(`Доступ на ${months} мес. · до ${dev} устройств`,
        `Access for ${months} months · up to ${dev} devices`)
      : uiText('Не удалось подтвердить стоимость тарифа', 'Plan price not confirmed');
  }
  if (payButton) payButton.textContent = state.paymentBusy
    ? uiText('Открываем оплату…', 'Opening checkout…')
    : state.pricingLoading ? uiText('Проверяем цену…', 'Checking price…')
    : canPay ? uiText(`Оплатить · ${chosen.price} ₽`, `Pay · ${chosen.price} RUB`)
      : uiText('Оплата временно недоступна', 'Checkout temporarily unavailable');
  document.querySelectorAll('.paywall-mini-tariffs .tariff-card').forEach(card => {
    const offer = state.catalogReady ? matrix[card.dataset.pwPlan] : null;
    const price = card.querySelector('.tariff-price-bold');
    const note = card.querySelector('.tariff-subnote');
    if (price) price.textContent = offer ? offer.price + ' ₽' : '—';
    if (note) note.textContent = priceNoteForOffer(card.dataset.pwPlan, offer);
    card.classList.toggle('unavailable', !offer);
    card.classList.toggle('selected', card.dataset.pwPlan === state.selectedPlanCode);
  });
}

// Render Servers
function serverDisplayName(server) {
  if (!server || server.code === 'auto') return uiText('Автоматически', 'Automatic');
  if (effectiveLanguage() !== 'en') return server.name || server.code;
  if (server.name_en && server.name_en !== server.country_en) return server.name_en;
  const country = server.country_en || server.name || server.code;
  return server.city_en ? country + ' • ' + server.city_en : country;
}

function serverProtocolLabel(server) {
  const protocol = String(server?.protocol || 'vless').toLowerCase();
  const security = String(server?.security || '').toLowerCase();
  if (protocol === 'hysteria2' || protocol === 'hy2') return 'Hysteria 2';
  if (protocol === 'vless' && security === 'reality') return 'VLESS Reality';
  if (protocol === 'vless' && security === 'tls') return 'VLESS TLS';
  return protocol.toUpperCase();
}

// Android names the transport under the protocol chip, so a server card
// explains how the tunnel actually runs instead of only naming the protocol.
function serverTransportLabel(server) {
  const network = String(server?.network || '').toLowerCase();
  if (network === 'grpc') return 'gRPC';
  if (network === 'xhttp') return 'XHTTP';
  if (network === 'ws') return 'WebSocket';
  if (network === 'httpupgrade') return 'HTTPUpgrade';
  if (network === 'hysteria' || network === 'udp') return 'QUIC';
  if (network === 'tcp' || network === 'raw') return 'TCP';
  return '';
}

function friendlyServerLabel(value) {
  const raw = String(value || '').trim();
  if (!raw) return '';
  // Hide technical hostnames, domains, IPs and ports from the client-facing UI.
  if (/[.:\/]/.test(raw)) return '';
  return raw;
}

function automaticServerSubtitle() {
  const rawName = state.vpnConnected && state.selectedServer.code === 'auto'
    ? String(state.metrics?.server_name || '').trim()
    : String(state.autoSelectedServer?.name || '').trim();
  const selectedName = friendlyServerLabel(rawName) || (state.vpnConnected && state.selectedServer.code === 'auto' ? String(state.metrics?.country || '').trim() : '');
  if (!selectedName) return uiText('Подберём сервер', 'We will choose a server');
  const ping = Number(state.autoSelectedServer?.ping) || Number(state.autoSelectedServer?.rtt_ms) || 0;
  const suffix = Number.isFinite(ping) && ping > 0 ? ` · ${ping} ms` : '';
  return uiText(`Выбран сервер: ${selectedName}${suffix}`, `Selected server: ${selectedName}${suffix}`);
}

function serverLatencyPresentation(server) {
  const measured = Number(server?.ping) || 0;
  const rtt = Number(server?.rtt_ms) || 0;
  const latency = measured > 0 ? measured : rtt > 0 ? rtt : measured;
  const tone = latency > 0 ? (latency <= 200 ? 'measured' : latency <= 350 ? 'medium' : 'slow')
    : latency === -2 ? 'failed'
      : latency === -3 ? 'checking'
        : latency === -4 ? 'queued' : 'unknown';
  const label = latency > 0 ? `${latency} ms`
    : latency === -2 ? uiText('Не удалось измерить', 'Could not measure')
      : latency === -3 ? uiText('Проверяем…', 'Checking…')
        : latency === -4 ? uiText('В очереди', 'Queued')
          : uiText('Не проверен', 'Not tested');
  // The value is the median of several handshakes, never the luckiest one. The
  // range and the share of failed attempts travel with it, so a jumpy
  // connection is visible instead of being hidden behind one number.
  const min = Number(server?.rtt_min_ms) || 0;
  const max = Number(server?.rtt_max_ms) || 0;
  const loss = Number(server?.rtt_loss_percent) || 0;
  const viaVpn = server?.ping_method === 'vpn_https';
  const range = min > 0 && max > min ? uiText(`, от ${min} до ${max} ms`, `, ${min} to ${max} ms`) : '';
  const unstable = loss > 0
    ? uiText(`, не ответило ${loss}% попыток`, `, ${loss}% of attempts did not answer`)
    : '';
  const title = latency > 0
    ? (viaVpn
      ? uiText(`Задержка через VPN: медиана ${latency} ms${range}${unstable}`,
        `Latency through the VPN: median ${latency} ms${range}${unstable}`)
      : uiText(`Сетевая задержка до сервера (TCP): медиана ${latency} ms${range}${unstable}`,
        `Round trip to the server (TCP): median ${latency} ms${range}${unstable}`))
    : label;
  return { latency, tone, label, title, aria: latency > 0 ? `${title}` : label };
}

// Windows draws no colour flag emoji, so a flag is painted in CSS from the ISO
// country code. Countries without a rule fall back to the two-letter code.
function applyCountryFlag(element, server) {
  if (!element) return;
  const code = String(server?.country_code || '').trim().toUpperCase();
  if (/^[A-Z]{2}$/.test(code)) {
    element.dataset.country = code;
    element.textContent = '';
    element.classList.add('country-flag');
  } else {
    delete element.dataset.country;
    element.textContent = '🌐';
    element.classList.remove('country-flag');
  }
  element.setAttribute('aria-hidden', 'true');
}

// Several probes can finish inside one display frame. Collapse their UI work
// into a single update so latency checks do not block interaction.
let vpnUiFrame = null;
function scheduleVpnUiUpdate() {
  if (vpnUiFrame !== null) return;
  const run = () => {
    vpnUiFrame = null;
    updateVpnUi();
  };
  vpnUiFrame = typeof requestAnimationFrame === 'function'
    ? requestAnimationFrame(run)
    : setTimeout(run, 16);
}

function renderServersList(filter = state.serverSearchQuery) {
  const autoSubtitle = document.querySelector('#recommended-server-auto .rec-server-info span');
  if (autoSubtitle) autoSubtitle.textContent = automaticServerSubtitle();
  const container = document.getElementById('servers-dynamic-list');
  if (!container) return;
  container.replaceChildren();
  const q = String(filter ?? '').toLocaleLowerCase().trim();
  const list = state.servers.filter(s =>
    !q || [s.name, s.name_en, s.country, s.country_en, s.city, s.city_en, s.code]
      .some(value => String(value || '').toLocaleLowerCase().includes(q))
  );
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
      ((effectiveLanguage() === 'en' ? srv.country_en : srv.country) ||
        uiText('Доступная локация', 'Available location'));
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
  const previous = state.selectedServer;
  const wasConnected = state.vpnConnected;
  const wasReconnecting = state.reconnectPending;
  const shouldRestoreConnection = wasConnected || wasReconnecting;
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
    const autoButton = document.getElementById('recommended-server-auto');
    autoButton?.classList.toggle('selected', server.code === 'auto');
    autoButton?.setAttribute('aria-pressed', String(server.code === 'auto'));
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
  const protocol = String(server?.protocol || '').toLowerCase();
  const security = String(server?.security || '').toLowerCase();
  // When no latency result exists yet, prefer Windows' best-supported
  // transport instead of an arbitrary catalog entry. Measured latency still
  // dominates this tie-break.
  if (protocol === 'vless' && security === 'reality') return 0;
  if (protocol === 'vless') return 1;
  if (protocol === 'hysteria2' || protocol === 'hy2') return 2;
  return 3;
}

// Узел, который только что перестал работать, не должен выиграть автовыбор
// повторно. Список не опустевает: если других серверов нет, он остаётся.
function excludeFailedServer(servers) {
  const skipped = state.recoverySkippedServer;
  if (!skipped) return servers;
  const rest = servers.filter(server => server.code !== skipped);
  return rest.length ? rest : servers;
}

function automaticServerCandidates(servers) {
  const supported = (Array.isArray(servers) ? servers : [])
    .filter(server => server && server.supported !== false && Number(server.ping) !== -2);
  const candidates = excludeFailedServer(supported);
  const latency = server => Number(server.ping) > 0
    ? Number(server.ping) : Number.POSITIVE_INFINITY;
  return candidates.sort((a, b) =>
    latency(a) - latency(b) || automaticServerProtocolRank(a) - automaticServerProtocolRank(b));
}

// Connection fallback must still work when every latency probe failed. The
// measured-success list is tried first, then nodes whose probe failed, so an
// all-“could not measure” catalog no longer disables automatic failover.
function automaticFallbackCandidates(servers) {
  const usable = excludeFailedServer((Array.isArray(servers) ? servers : [])
    .filter(server => server && server.supported !== false && ![-3, -4].includes(Number(server.ping))));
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
  return automaticServerCandidates(servers)
    .find(serverHasFreshMeasurement) || null;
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
    if (state.cancelRequested || state.selectedServer.code !== 'auto' ||
        !isRetryableAutomaticServerFailure(firstError)) {
      throw firstError;
    }
    const attempted = new Set(code ? [code] : []);
    const fallbacks = automaticFallbackCandidates(state.servers)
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

