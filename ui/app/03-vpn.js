'use strict';

// What the protection service really is, as reported by Windows and by the
// service itself. This is the difference between "not installed", "still
// starting" and "running but not answering", which one sentence used to hide.
async function loadServiceHealth() {
  const summary = document.getElementById('service-health-summary');
  try {
    const health = await invoke('service_health');
    if (summary) {
      const running = health?.state === 'running';
      const message = running
        ? uiText('Служба защиты работает.', 'The protection service is running.')
        : [health?.message, health?.hint].filter(Boolean).join(' ');
      summary.textContent = message;
      summary.classList.toggle('is-warning', !running);
    }
    return health;
  } catch (error) {
    if (summary) {
      summary.textContent = String(error?.message || error || '');
      summary.classList.add('is-warning');
    }
    return null;
  }
}

// The service's log, read through the service itself: the window never opens a
// protected file, and the service removes secrets before answering.
async function showServiceLogs() {
  const output = document.getElementById('service-log-output');
  const result = document.getElementById('diagnostics-copy-result');
  if (!output) return;
  output.classList.remove('hidden');
  output.textContent = uiText('Читаем журнал службы…', 'Reading the service log…');
  try {
    const logs = await invoke('service_logs', { maxBytes: 65536 });
    const text = String(logs?.text || '').trim();
    output.textContent = text || uiText('Служба не записала ни одной строки.',
      'The service has logged nothing yet.');
    if (result) {
      result.textContent = logs?.disk_unavailable
        ? uiText('Журнал хранится только в памяти службы.', 'The log is held in service memory only.')
        : logs?.truncated
          ? uiText('Показаны последние строки журнала.', 'The newest log lines are shown.')
          : '';
    }
    try {
      await navigator.clipboard.writeText(text);
    } catch (_) {
      // Copying is a convenience; the text is already on screen.
    }
  } catch (error) {
    output.textContent = uiText('Не удалось прочитать журнал службы.',
      'The service log could not be read.');
    if (result) result.textContent = String(error?.message || error || '');
  }
}

// Local health report, explicitly distinct from verified internet egress.
async function refreshVpnHealth() {
  const details = document.getElementById('vpn-health-details');
  if (!details) return;
  const epoch = state.sessionEpoch;
  const sequence = state.vpnSequence;
  const refresh = document.getElementById('btn-vpn-health-refresh');
  if (refresh) refresh.disabled = true;
  details.textContent = uiText('Проверяем соединение…', 'Checking the connection…');
  try {
    const report = await invoke('vpn_health_report');
    const checked = (v, yes, no) => v === true ? yes : v === false ? no :
      uiText('проверка недоступна', 'check unavailable');
    const adapter = {
      up: uiText('активен', 'up'),
      down: uiText('неактивен', 'down'),
      missing: uiText('не обнаружен', 'missing'),
      unknown: uiText('неизвестно', 'unknown')
    }[report?.adapter] || uiText('неизвестно', 'unknown');
    const issues = {
      permissions: uiText('Возможна ошибка прав доступа Windows.', 'Possible Windows permission issue.'),
      adapter: uiText('Обнаружена ошибка сетевого адаптера Wintun.', 'Wintun adapter error detected.'),
      routes: uiText('Обнаружена ошибка таблицы маршрутов.', 'Routing table error detected.'),
      dns: uiText('В журнале Xray есть сообщение о сбое DNS.', 'Xray logged a DNS-related failure.'),
      xray: uiText('В журнале Xray есть сообщения об ошибках соединений.', 'Xray logged connection errors.'),
      unknown: uiText('Нет конкретной причины в локальном журнале.', 'No specific reason in local log.')
    };
    const freshEgress = {
      paths_match: uiText('сайты открываются через VPN', 'sites load through the VPN'),
      routing_bypass: uiText('трафик идёт мимо VPN', 'traffic bypasses the VPN'),
      // Проверяющий сервис не ответил — это недоступность проверки, а не ошибка сети.
      server_unreachable: uiText('проверка недоступна', 'check unavailable'),
      tun_no_traffic: uiText('VPN запущен, но трафик Windows не проходит',
        'the VPN is running, but Windows traffic does not pass'),
      baseline_unknown: uiText('сайты открываются через VPN', 'sites load through the VPN'),
      traffic_observed_unverified: uiText('сайты открываются через VPN', 'sites load through the VPN'),
      exit_unchanged: uiText('трафик идёт мимо VPN', 'traffic bypasses the VPN'),
      probe_unavailable: uiText('проверка недоступна', 'check unavailable'),
      not_running: uiText('проверка не проводилась', 'not checked'),
      unknown: uiText('проверка недоступна', 'check unavailable')
    };
    // Локальные признаки туннеля без выхода наружу: адаптер, маршрут и DNS
    // работают, но внешний проверяющий сервис не ответил. Это не ошибка.
    const runtimeHealthy = report?.runtime_healthy === true;
    // IPv6 is protected when the TUN carries it, when the network has no IPv6
    // at all, or when an older report only proved the TUN route.
    const ipv6Ok = report?.ipv6_protected === true || report?.physical_ipv6 === false ||
      (report?.ipv6_protected == null && report?.ipv6_default === true);
    const localPathHealthy = report?.adapter === 'up' && report?.ipv4_default === true &&
      report?.effective_ipv4 === true && report?.dns_resolution === true && ipv6Ok;
    const lines = [
      uiText('Процесс Xray: ', 'Xray process: ') +
        checked(report?.process_tracked, uiText('управляется службой VPN', 'supervised by the VPN service'), uiText('не запущен', 'not running')),
      uiText('Адаптер TUN: ', 'TUN adapter: ') + adapter,
      uiText('Маршрут IPv4: ', 'IPv4 route: ') +
        checked(report?.ipv4_default, uiText('установлен', 'installed'), uiText('отсутствует', 'missing')),
      uiText('Восстановление сети: ', 'Network recovery: ') +
        (report?.network_recovery_required === true
          ? uiText('нужно повторить; ByMeVPN не подтвердил очистку', 'retry required; ByMeVPN could not confirm cleanup')
          : uiText('последняя очистка подтверждена', 'last cleanup confirmed')),
      uiText('Маршрут IPv6: ', 'IPv6 route: ') +
        checked(report?.ipv6_default, uiText('установлен', 'installed'), uiText('отсутствует', 'missing')),
      uiText('Защита IPv6: ', 'IPv6 protection: ') +
        (report?.physical_ipv6 === false
          ? uiText('в этой сети нет IPv6 — утечки нет', 'no IPv6 on this network — no leak')
          : ipv6Ok
            ? uiText('трафик IPv6 идёт через VPN', 'IPv6 traffic goes through the VPN')
            : uiText('IPv6 может идти мимо VPN', 'IPv6 may bypass the VPN')),
      uiText('Выбранный Windows маршрут IPv4: ', 'Windows-selected IPv4 route: ') +
        checked(report?.effective_ipv4, uiText('через ByMeVPN TUN', 'via ByMeVPN TUN'),
          uiText('мимо VPN — трафик идёт напрямую', 'bypasses the VPN — traffic goes direct')),
      uiText('Системный DNS: ', 'System DNS: ') +
        checked(report?.dns_resolution, uiText('тестовый домен разрешён', 'test hostname resolved'),
          uiText('тестовый запрос не прошёл', 'test lookup unsuccessful')),
      uiText('Доступ в интернет: ', 'Internet access: ') +
        (freshEgress[report?.egress_probe] || freshEgress.unknown),
      runtimeHealthy
        ? uiText('Текущие сетевые проверки пройдены.', 'Current connectivity checks passed.')
        : localPathHealthy
          ? uiText('Локальные проверки пройдены. Проверка через интернет недоступна.',
            'Local checks passed. The online check is unavailable.')
          : report?.xray_hint === 'dns' && report?.dns_resolution === true
            ? uiText('Ранее Xray сообщал о DNS-сбое; текущий DNS-тест успешен.',
              'Xray logged a DNS error; the current DNS test succeeded.')
            : (issues[report?.xray_hint] || issues.unknown)
    ];
    if (report?.baseline_known === false) {
      lines.push(uiText('До подключения адрес не запоминался.',
        'The address was not recorded before connecting.'));
    }
    details.textContent = lines.join('\n');
    // The native report updates the active tunnel only when its identity and
    // process still match. Discard older status replies before updating Home.
    if (epoch === state.sessionEpoch && sequence === state.vpnSequence &&
        !state.connectionBusy && state.vpnConnected && report?.process_tracked) {
      state.vpnSequence += 1;
      state.vpnVerified = report?.runtime_healthy === true && report?.ip_verified === true;
      state.metrics = { ...state.metrics, proof: report?.egress_probe, verified: state.vpnVerified };
      updateVpnUi();
      void checkVpnStatus();
    }
  } catch (_) {
    details.textContent = uiText('Не удалось выполнить локальную проверку. Проверьте журнал Windows.',
      'Local diagnostics unavailable. Check the Windows logs.');
  } finally {
    if (refresh) refresh.disabled = false;
  }
}

// VPN Lifecycle & Real-time Metrics
// Android's power control stops a tunnel in progress: one more tap while the
// engine is still connecting must abort it instead of being ignored.
function canCancelConnect() {
  // Пока идёт любая попытка подключения — включая автопереключение после
  // падения сервера — кнопка остаётся нажимаемой и отменяет её.
  return state.connectionBusy && !state.cancelRequested && state.vpnPhase !== 'disconnecting';
}

async function cancelVpnConnect() {
  if (!canCancelConnect()) return;
  state.cancelRequested = true;
  updateVpnUi();
  // vpn_stop сам взводит флаг отмены и ждёт освобождения шлюза, поэтому
  // отмена больше не ждёт таймер: пользователь видит результат сразу.
  await invoke('vpn_stop').catch(() => {});
  await invoke('vpn_cancel_connect').catch(() => {});
}

async function toggleVpn(allowServerSwitch = false) {
  if (state.connectionBusy) {
    if (canCancelConnect()) await cancelVpnConnect();
    return;
  }
  if (state.serverSwitchBusy && allowServerSwitch !== true) return;
  const disconnectRequested = state.vpnConnected || state.reconnectPending;
  if (!disconnectRequested && (!state.subscription || state.subscription.status === 'unknown' || subscriptionExpired(state.subscription))) {
    openTrialScreen();
    return;
  }
  state.connectionBusy = true;
  state.cancelRequested = false;
  state.vpnSequence += 1;
  state.connectionError = null;
  state.vpnPhase = disconnectRequested ? 'disconnecting' : 'connecting';
  updateVpnUi();
  try {
  if (disconnectRequested) {
    try {
      await invoke('vpn_stop');
      state.vpnConnected = false;
      state.vpnVerified = false;
      state.reconnectPending = false;
      if (state.timerInterval) {
        clearInterval(state.timerInterval);
        state.timerInterval = null;
      }
      if (state.pollInterval) {
        clearInterval(state.pollInterval);
        state.pollInterval = null;
      }
      updateVpnUi();
      showToast('VPN отключён');
    } catch (err) {
      state.connectionError = typeof err === 'string' ? err : 'Ошибка отключения';
      // An OS route cleanup warning does not mean Xray is still running.
      // Recheck the native process rather than leaving a false green UI.
      try {
        const status = await invoke('vpn_status');
        if (status?.connected === false) {
          state.vpnConnected = false;
          state.vpnVerified = false;
        }
      } catch (_) { /* Keep the last known state if native status is unavailable. */ }
      showToast(state.connectionError, true);
    }
  } else {
    // Strict check: active or trial subscription required!
    const sub = state.subscription;
    const hasActiveSub = sub && ['active', 'trial', 'grace'].includes(sub.status);
    if (sub?.status === 'unknown') {
      showToast('Не удалось проверить подписку. Обновите аккаунт и повторите попытку.', true);
      await refreshAccountSnapshot();
      return;
    }
    if (!hasActiveSub) {
      openTrialScreen();
      return;
    }

    if (!state.servers.length) await loadAvailableServers();
    if (!state.servers.some(server => server.supported !== false)) {
      showToast('Не удалось получить совместимые серверы. Проверьте сеть и обновите список.', true);
      return;
    }

    try {
      // Match Android's automatic selection: use the fastest measured node,
      // otherwise pick a concrete catalog candidate instead of letting the
      // backend choose an uncontrolled server. The candidate is still a
      // guess, so the automatic fallback below remains in place.
      // A stale measurement is not a reason to connect blind: refresh it in
      // the background while this connect uses the protocol-ranked candidate.
      if (state.selectedServer.code === 'auto' && !state.servers.some(serverHasFreshMeasurement)) {
        autoMeasureServerLatencyIfNeeded();
      }
      const autoTarget = state.selectedServer.code === 'auto' && !state.serversStale
        ? (chooseAutomaticServer(state.servers) || automaticFallbackCandidates(state.servers)[0] || null)
        : null;
      state.autoSelectedServer = autoTarget || null;
      updateVpnUi();
      const code = state.selectedServer.code === 'auto'
        ? (autoTarget?.code || null)
        : state.selectedServer.code;
      const metrics = await startVpnWithAutomaticFallback(code);
      state.vpnConnected = metrics?.connected === true;
      if (!state.vpnConnected) throw new Error('Движок не подтвердил соединение');
      state.vpnVerified = metrics?.verified === true;
      state.connectedSeconds = 0;
      if (metrics) {
        state.metrics = metrics;
      }
      startLiveTimer();
      startStatusPolling();
      updateVpnUi();
      // The verified state is already shown next to the power control; a toast
      // on every connect only added noise (Android has none).
    } catch (err) {
      state.vpnConnected = false;
      state.vpnVerified = false;
      if (state.cancelRequested) {
        // Cancelling is a user action, not a failure: no red error state.
        state.connectionError = null;
        showToast(uiText('Подключение отменено.', 'Connection canceled.'));
      } else {
        const errMsg = typeof err === 'string' ? err : (err?.message || 'Не удалось подключиться');
        state.connectionError = errMsg;
        showToast(errMsg, true);
        // HTTP 403 may be caused by HWID or unavailable 3x-ui; never erase
        // entitlement or advertise a new purchase solely because VPN failed.
        if (errMsg.includes('подписки')) void refreshAccountSnapshot();
      }
      updateVpnUi();
    }
  }
  } finally {
    state.connectionBusy = false;
    state.cancelRequested = false;
    state.vpnPhase = state.vpnConnected ? 'connected' : 'idle';
    updateVpnUi();
  }
}

async function checkVpnStatus() {
  if (state.connectionBusy) return;
  const epoch = state.sessionEpoch;
  const sequence = state.vpnSequence;
  try {
    const status = await invoke('vpn_status');
    if (epoch !== state.sessionEpoch || sequence !== state.vpnSequence || state.connectionBusy) return;
    const wasConnected = state.vpnConnected;
    if (status && status.connected) {
      state.vpnVerified = status.verified === true;
      state.vpnConnected = true;
      state.vpnPhase = 'connected';
      state.reconnectPending = false;
      state.connectedSeconds = status.connected_seconds || 0;
      state.metrics = status;
      startLiveTimer();
      startStatusPolling();
    } else {
      state.vpnVerified = false;
      state.vpnConnected = false;
      if (state.timerInterval) {
        clearInterval(state.timerInterval);
        state.timerInterval = null;
      }
      if (state.pollInterval) {
        clearInterval(state.pollInterval);
        state.pollInterval = null;
      }
      if (wasConnected) void handleServerDrop(status?.proof);
    }
    updateVpnUi();
  } catch (err) {
    // Ignore offline error
  }
}

// Разрыв туннеля можно объяснить клиенту одной фразой: сервер перестал
// работать. В автоматическом режиме приложение сразу уходит на другую страну,
// в ручном — просто просит выбрать её. Промежуточных «восстанавливаем» нет.
async function handleServerDrop(proof) {
  if (state.recoveringFromDrop) return;
  if (state.timerInterval) {
    clearInterval(state.timerInterval);
    state.timerInterval = null;
  }
  state.vpnConnected = false;
  state.vpnVerified = false;
  state.reconnectPending = false;
  if (proof === 'network_recovery_required') {
    // Сеть Windows осталась в состоянии туннеля: только перезагрузка вернёт
    // обычный интернет, поэтому говорим прямо об этом.
    if (state.pollInterval) {
      clearInterval(state.pollInterval);
      state.pollInterval = null;
    }
    state.vpnPhase = 'idle';
    state.connectionError = uiText('Перезагрузите компьютер, чтобы интернет снова заработал.',
      'Restart your computer to restore the internet.');
    updateVpnUi();
    return;
  }
  if (state.settings.autoReconnect !== true) {
    if (state.pollInterval) {
      clearInterval(state.pollInterval);
      state.pollInterval = null;
    }
    state.vpnPhase = 'idle';
    state.connectionError = uiText(
      `Сервер «${serverDisplayName(state.selectedServer)}» перестал работать. Выберите другую страну.`,
      `The “${serverDisplayName(state.selectedServer)}” server stopped responding. Pick another country.`);
    updateVpnUi();
    return;
  }
  state.recoveringFromDrop = true;
  state.vpnPhase = 'reconnecting';
  // Упавший узел больше не выбирается автоматически, а нативную попытку
  // вернуть тот же сервер снимаем до своего переключения.
  state.recoverySkippedServer = state.autoSelectedServer?.code ||
    (state.selectedServer.code !== 'auto' ? state.selectedServer.code : null);
  updateVpnUi();
  showToast(uiText('Сервер перестал работать. Подключаемся через другую страну.',
    'The server stopped responding. Connecting through another country.'));
  try {
    await invoke('vpn_stop').catch(() => {});
    if (!state.connectionBusy) await toggleVpn(true);
  } finally {
    state.recoveringFromDrop = false;
    state.recoverySkippedServer = null;
    if (!state.vpnConnected && !state.connectionBusy && state.vpnPhase === 'reconnecting') {
      state.vpnPhase = 'idle';
      updateVpnUi();
    }
  }
}

function startStatusPolling() {
  if (state.pollInterval) clearInterval(state.pollInterval);
  const epoch = state.sessionEpoch;
  const interval = setInterval(async () => {
    if (epoch !== state.sessionEpoch || state.pollInterval !== interval) {
      clearInterval(interval);
      if (state.pollInterval === interval) state.pollInterval = null;
      return;
    }
    if ((state.vpnConnected || state.reconnectPending) && !state.connectionBusy &&
        !document.hidden && !state.pollBusy) {
      const sequence = state.vpnSequence;
      state.pollBusy = true;
      try {
        const status = await invoke('vpn_status');
        if (epoch !== state.sessionEpoch || sequence !== state.vpnSequence ||
            state.connectionBusy || state.pollInterval !== interval) return;
        state.pollFailures = 0;
        state.vpnVerified = status?.connected === true && status?.verified === true;
        if (status) {
          const wasConnected = state.vpnConnected;
          state.vpnConnected = status.connected === true;
          state.metrics = status;
          state.connectedSeconds = status.connected_seconds || 0;
          if (state.vpnConnected) {
            state.reconnectPending = false;
            state.vpnPhase = 'connected';
            state.connectionError = null;
            startLiveTimer();
            updateVpnUi();
          } else if (wasConnected) {
            updateVpnUi();
            void handleServerDrop(status?.proof);
          }
        }
      } catch (err) {
        if (epoch === state.sessionEpoch && sequence === state.vpnSequence &&
            state.pollInterval === interval && !state.connectionBusy) {
          state.pollFailures += 1;
          if (state.pollFailures >= 3) {
            state.vpnVerified = false;
            updateVpnUi();
          }
        }
      } finally {
        state.pollBusy = false;
      }
    }
  }, 5000);
  state.pollInterval = interval;
}

// Pause heavy polling when app window is hidden/minimized
document.addEventListener('visibilitychange', () => {
  if (document.hidden) {
    if (state.pollInterval) {
      clearInterval(state.pollInterval);
      state.pollInterval = null;
    }
  } else {
    if ((state.vpnConnected || state.reconnectPending) && !state.pollInterval) startStatusPolling();
    if (state.user) void refreshAccountSnapshot();
  }
});

function startLiveTimer() {
  if (state.timerInterval) clearInterval(state.timerInterval);
  state.timerInterval = setInterval(() => {
    state.connectedSeconds++;
    const timerEl = document.getElementById('vpn-live-timer');
    if (timerEl) {
      timerEl.textContent = formatTime(state.connectedSeconds);
    }
  }, 1000);
}

function formatTime(seconds) {
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  const s = seconds % 60;
  const pad = (n) => String(n).padStart(2, '0');
  return `${pad(h)}:${pad(m)}:${pad(s)}`;
}

// Follow Android's System/RU/EN preference. Unsupported OS locales fall back to RU.
function effectiveLanguage() {
  const selected = state.settings.language;
  if (selected === 'ru' || selected === 'en') return selected;
  const locale = typeof navigator === 'undefined' ? '' :
    (navigator.languages?.[0] || navigator.language || '');
  return /^en(?:-|$)/i.test(locale) ? 'en' : 'ru';
}

// Runtime strings must use the same locale as the Android app.
function uiText(ru, en) {
  return effectiveLanguage() === 'en' ? en : ru;
}

// Dynamic notifications use the same locale as static data-i18n labels.
// Backend-provided diagnostics are intentionally left intact until the API
// offers machine-readable error codes for reliable localization.
const TOAST_EN = Object.freeze({
  "Сервер недоступен. Вы можете повторить проверку сеанса.": "Server unavailable. You can retry session recovery.",
  "Не удалось загрузить реальные серверы. Проверьте соединение.": "Could not load VPN servers. Check your connection.",
  "Тарифы сейчас недоступны: оплата временно заблокирована.": "Plans are unavailable. Checkout is temporarily disabled.",
  "ID аккаунта пока не загружен": "Your account ID has not loaded yet.",
  "ID аккаунта скопирован": "Account ID copied.",
  "Не удалось скопировать ID": "Could not copy the account ID.",
  "Копирование недоступно на этом устройстве": "Copy is unavailable on this device.",
  "Вход выполнен": "Signed in successfully.",
  "Код входа отправлен на почту. Он действует 10 минут.": "A sign-in code was sent to your email. It is valid for 10 minutes.",
  "Не удалось войти": "Sign-in failed.",
  "Заполните обязательные поля": "Complete the required fields.",
  "Аккаунт создан": "Account created.",
  "Введите шестизначный код из письма.": "Enter the six-digit code from your email.",
  "Не удалось зарегистрироваться": "Could not create your account.",
  "Вход через Google отменён.": "Google sign-in canceled.",
  "Вход через Telegram подтверждён": "Telegram sign-in confirmed.",
  "Не удалось начать вход через Telegram": "Could not start Telegram sign-in.",
  "Дождитесь завершения подключения или отключения": "Wait for VPN connection or disconnection to finish.",
  "Не удалось остановить VPN перед выходом.": "Could not disconnect VPN before signing out.",
  "Вы вышли из системы": "Signed out.",
  "Дождитесь завершения работы VPN": "Wait for the VPN operation to finish.",
  "Аккаунт удалён": "Account deleted.",
  "Не удалось удалить аккаунт": "Could not delete your account.",
  "VPN отключён": "VPN disconnected.",
  "Ошибка отключения": "Could not disconnect VPN.",
  "Не удалось проверить подписку. Обновите аккаунт и повторите попытку.": "Could not verify your subscription. Refresh the account and retry.",
  "Для подключения требуется активный доступ (3 дня бесплатно или тариф).": "You need an active subscription or free trial to connect.",
  "Не удалось получить совместимые серверы. Проверьте сеть и обновите список.": "No compatible servers available. Check your network and refresh.",
  "Подключение отменено.": "Connection canceled.",
  "Устройство успешно отключено": "Device disconnected.",
  "Не удалось отключить устройство": "Could not disconnect device.",
  "Активация 3 дней бесплатного доступа...": "Activating 3 days of free access...",
  "Пробный период на 3 дня успешно активирован (0 ₽)!": "3-day free trial activated (0 RUB).",
  "Не удалось активировать пробный период": "Could not activate free trial.",
  "Тарифы сейчас недоступны. Повторите загрузку позже.": "Plans unavailable. Retry later.",
  "Выбранное число устройств недоступно. Обновите тарифы.": "Selected device count is unavailable. Refresh plans.",
  "Цена тарифа не подтверждена сервером.": "The plan price has not been verified by the server.",
  "Выбранный тариф недоступен для оплаты. Обновите список.": "The selected plan is unavailable for checkout. Refresh plans.",
  "Неожиданный платёжный провайдер.": "Unexpected payment provider.",
  "Сервер не вернул подтверждённые данные счёта": "The server did not return a valid invoice.",
  "Формирование счёта ЮKassa...": "Creating a YooKassa invoice...",
  "Ожидаем подтверждение конкретного счёта от сервера": "Waiting for confirmation of this invoice.",
  "Счёт отменён. Можно создать новый платёж.": "Invoice canceled. You can create a new payment.",
  "Оплата подтверждена, подписка обновлена.": "Payment confirmed. Subscription updated.",
  "Счёт ожидает подтверждения. Повторное открытие продолжит его проверку.": "Payment is pending. Reopening will resume verification.",
  "Не удалось проверить счёт.": "Could not verify invoice.",
  "Настройки сохранены": "Settings saved.",
  "Не удалось сохранить настройку. Изменение отменено.": "Could not save settings. Change reverted.",
  "Данные аккаунта обновлены": "Account refreshed.",
  "Не удалось обновить аккаунт": "Could not refresh account.",
  "Не удалось сохранить выбор сервера": "Could not save the selected server."
});
function localizedToast(text) {
  const original = String(text || '');
  if (effectiveLanguage() !== 'en') return original;
  if (TOAST_EN[original]) return TOAST_EN[original];
  if (original.startsWith('Выбран сервер: ')) return 'Server selected: ' + original.slice('Выбран сервер: '.length);
  return original;
}

function homeNoPlanPresentation(sub, trialBusy = false, subscriptionBusy = false, trialPreparing = false) {
  const reason = String(sub?.trial_unavailable_reason ?? sub?.trialUnavailableReason ?? '');
  if (!sub || sub.status === 'unknown') {
    return {
      heading: subscriptionBusy
        ? uiText('Проверяем подписку…', 'Checking subscription…')
        : uiText('Не удалось проверить подписку', 'Could not check subscription'),
      description: subscriptionBusy
        ? uiText('Загружаем данные аккаунта.', 'Loading account details.')
        : uiText('Повторите проверку, чтобы обновить данные аккаунта.', 'Retry to refresh your account details.'),
      button: subscriptionBusy
        ? uiText('Проверяем…', 'Checking…')
        : uiText('Повторить проверку', 'Retry status check'),
      action: 'refresh', disabled: subscriptionBusy
    };
  }
  if (trialPreparing) {
    return {
      heading: uiText('3 дня бесплатно', '3 days free'),
      description: uiText('Попробуйте сервис перед покупкой.', 'Try the service before buying.'),
      button: uiText('Готовим серверы…', 'Preparing servers…'), action: 'trial', disabled: true
    };
  }
  if (trialBusy) {
    return {
      heading: uiText('3 дня бесплатно', '3 days free'),
      description: uiText('Попробуйте сервис перед покупкой.', 'Try the service before buying.'),
      button: uiText('Подключаем пробный период…', 'Activating your trial…'), action: 'trial', disabled: true
    };
  }
  if (reason === 'trial_already_used') {
    return {
      heading: uiText('Пробный период использован', 'Free trial already used'),
      description: uiText('Выберите тариф, чтобы продолжить пользоваться VPN.', 'Choose a plan to continue using VPN.'),
      button: uiText('Посмотреть тарифы', 'View plans'), action: 'plans', disabled: false
    };
  }
  if (reason === 'trial_activation_pending') {
    return {
      heading: uiText('Проверяем активацию', 'Checking activation'),
      description: uiText('Обновите статус через некоторое время.', 'Refresh your status in a little while.'),
      button: uiText('Обновить статус', 'Refresh status'), action: 'refresh', disabled: false
    };
  }
  if (['eligibility_check_unavailable', 'device_confirmation_required', 'subscription_check_unavailable'].includes(reason)) {
    return {
      heading: uiText('Подписка не активна', 'Subscription inactive'),
      description: uiText('Не удалось проверить доступность пробного периода. Попробуйте ещё раз.',
        'Could not check trial availability. Please try again.'),
      button: uiText('Обновить статус', 'Refresh status'), action: 'refresh', disabled: false
    };
  }
  if (sub.trial_available === true) {
    return {
      heading: uiText('3 дня бесплатно', '3 days free'),
      description: uiText('Попробуйте сервис перед покупкой.', 'Try the service before buying.'),
      button: uiText('Активировать бесплатно', 'Activate free trial'), action: 'trial', disabled: false
    };
  }
  return {
    heading: uiText('Подписка не активна', 'Subscription inactive'),
    description: uiText('Выберите подходящий тариф.', 'Choose a plan that works for you.'),
    button: uiText('Посмотреть тарифы', 'View plans'), action: 'plans', disabled: false
  };
}

function shouldOfferTelegramRecovery(user, subscription) {
  const email = typeof user?.email === 'string' ? user.email.trim() : '';
  return Boolean(user?.id) && subscription?.status === 'none' &&
    (user.is_google === true || email.length > 0);
}

function updateNoPlanPresentation() {
  const presentation = homeNoPlanPresentation(
    state.subscription,
    state.trialBusy,
    state.subscriptionRefreshCount > 0,
    state.trialPreparing
  );
  const heading = document.getElementById('no-plan-trial-heading');
  const description = document.getElementById('no-plan-trial-desc');
  const button = document.getElementById('btn-no-plan-trial');
  const label = button?.querySelector?.('[data-i18n="no_plan_trial_button"]');
  const error = document.getElementById('no-plan-trial-error');
  const pricing = document.getElementById('btn-no-plan-pricing');
  const telegramRecovery = document.getElementById('btn-no-plan-telegram');
  const accessUnknown = !state.subscription || state.subscription.status === 'unknown' ||
    subscriptionExpired(state.subscription);
  if (heading) heading.textContent = presentation.heading;
  if (description) description.textContent = presentation.description;
  if (label) label.textContent = presentation.button;
  if (button) {
    button.disabled = presentation.disabled;
    button.setAttribute('aria-busy', String(presentation.disabled));
  }
  if (error) {
    error.textContent = state.trialError || '';
    error.classList.toggle('hidden', !state.trialError);
  }
  pricing?.classList?.toggle('hidden', accessUnknown);
  if (telegramRecovery) {
    telegramRecovery.classList.toggle('hidden', !shouldOfferTelegramRecovery(state.user, state.subscription));
    telegramRecovery.disabled = state.authBusy || tgStarting;
    telegramRecovery.setAttribute('aria-busy', String(tgStarting));
  }
}

function handleHomeNoPlanAction() {
  const presentation = homeNoPlanPresentation(
    state.subscription,
    state.trialBusy,
    state.subscriptionRefreshCount > 0,
    state.trialPreparing
  );
  if (presentation.disabled) return;
  const { action } = presentation;
  if (action === 'trial') return handleActivateTrial();
  if (action === 'refresh') return void refreshAccountSnapshot(true);
  if (action === 'plans') return openPricingScreen();
}

function trialPagePresentation(sub, checking = false, activating = false, signedIn = true) {
  const reason = String(sub?.trial_unavailable_reason ?? sub?.trialUnavailableReason ?? '');
  const unknown = !sub || sub.status === 'unknown' || subscriptionExpired(sub);
  const hasAccess = ['active', 'trial', 'grace'].includes(sub?.status);
  const alreadyUsed = reason === 'trial_already_used';
  const canActivate = Boolean(signedIn && !unknown && !hasAccess && sub?.trial_available === true);
  return {
    heading: alreadyUsed ? uiText('Пробный период использован', 'Free trial already used')
      : uiText('Пробный период', 'Free trial'),
    description: uiText('Доступность пробного периода зависит от аккаунта.',
      'Trial availability depends on your account.'),
    usedNote: uiText('Пробный период уже использован.', 'The free trial has already been used.'),
    showUsedNote: alreadyUsed,
    canActivate,
    activateDisabled: !canActivate || checking || activating,
    activateLabel: activating ? uiText('Подключаем…', 'Activating…')
      : uiText('Активировать бесплатно', 'Activate free trial'),
    showPlans: true
  };
}

function updateTrialScreen() {
  const presentation = trialPagePresentation(
    state.subscription,
    state.trialPageChecking,
    state.trialBusy,
    Boolean(state.user?.id)
  );
  const heading = document.getElementById('trial-page-heading');
  const usedNote = document.getElementById('trial-page-used-note');
  const activate = document.getElementById('btn-trial-activate');
  const plans = document.getElementById('btn-trial-plans');
  if (heading) heading.textContent = presentation.heading;
  if (usedNote) {
    usedNote.textContent = presentation.usedNote;
    usedNote.classList.toggle('hidden', !presentation.showUsedNote);
  }
  if (activate) {
    activate.classList.toggle('hidden', !presentation.canActivate);
    activate.disabled = presentation.activateDisabled;
    activate.textContent = presentation.activateLabel;
    activate.setAttribute('aria-busy', String(state.trialBusy));
  }
  if (plans) plans.classList.toggle('hidden', !presentation.showPlans);
}

