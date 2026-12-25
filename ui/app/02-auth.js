'use strict';

// Authentication Handlers
function setAuthPending(pending) {
  state.authBusy = pending;
  for (const id of [
    'btn-submit-login', 'btn-submit-register',
    'btn-tg-login-modal', 'btn-tg-register-modal',
    'btn-google-login', 'btn-google-register',
    'btn-email-code-verify', 'btn-email-code-resend',
    'btn-email-code-change', 'email-verification-code'
  ]) {
    const element = document.getElementById(id);
    if (element) {
      element.disabled = pending;
      element.setAttribute('aria-busy', String(pending));
    }
  }
}

function setFieldError(errorId, message, inputId = '') {
  const element = document.getElementById(errorId);
  if (element) {
    element.textContent = message || '';
    element.classList.toggle('hidden', !message);
  }
  const input = inputId ? document.getElementById(inputId) : null;
  if (input) input.setAttribute('aria-invalid', message ? 'true' : 'false');
}

function clearAuthErrors(mode = 'login') {
  const prefix = mode === 'register' ? 'register' : 'login';
  setFieldError(`${prefix}-email-error`, '', `${prefix}-email`);
  setFieldError(`${prefix}-auth-error`, '');
}

function validEmailFormat(email) {
  return /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(String(email || ''));
}

let pendingEmailAuth = '';
let pendingEmailAuthMode = 'login';

function showEmailCodePanel(email, mode) {
  pendingEmailAuth = String(email || '').trim().toLowerCase();
  pendingEmailAuthMode = mode === 'register' ? 'register' : 'login';
  document.getElementById('auth-box-login')?.classList.add('hidden');
  document.getElementById('auth-box-register')?.classList.add('hidden');

  const panel = document.getElementById('email-code-panel');
  const input = document.getElementById('email-verification-code');
  const description = document.getElementById('email-code-description');
  const error = document.getElementById('email-code-error');
  if (input) {
    input.value = '';
    input.disabled = false;
  }
  if (description) {
    description.textContent = uiText(
      `Введите шестизначный код из письма, отправленного на ${pendingEmailAuth}. Код действует 10 минут.`,
      `Enter the six-digit code sent to ${pendingEmailAuth}. It is valid for 10 minutes.`
    );
  }
  if (error) {
    error.textContent = '';
    error.classList.add('hidden');
  }
  panel?.classList.remove('hidden');
  input?.focus();
}

function returnToEmailForm() {
  const mode = pendingEmailAuthMode;
  pendingEmailAuth = '';
  const input = document.getElementById('email-verification-code');
  const error = document.getElementById('email-code-error');
  if (input) input.value = '';
  if (error) {
    error.textContent = '';
    error.classList.add('hidden');
  }
  document.getElementById('email-code-panel')?.classList.add('hidden');
  showAuthScreen(mode);
  const emailInput = document.getElementById(mode === 'register' ? 'register-email' : 'login-email');
  if (emailInput) emailInput.value = '';
  emailInput?.focus();
}

async function requestEmailCode(mode, event) {
  event?.preventDefault();
  if (state.authBusy) return;
  const normalizedMode = mode === 'register' ? 'register' : 'login';
  clearAuthErrors(normalizedMode);
  const inputId = normalizedMode === 'register' ? 'register-email' : 'login-email';
  const email = document.getElementById(inputId)?.value?.trim().toLowerCase();
  const errorId = normalizedMode === 'register' ? 'register-email-error' : 'login-email-error';
  if (!validEmailFormat(email)) {
    setFieldError(
      errorId,
      uiText('Введите корректный email.', 'Enter a valid email address.'),
      inputId
    );
    document.getElementById(inputId)?.focus();
    return;
  }

  setAuthPending(true);
  try {
    await invoke('auth_request_email_code', { email });
    showEmailCodePanel(email, normalizedMode);
    showToast(uiText(
      'Код входа отправлен на почту. Он действует 10 минут.',
      'A sign-in code was sent to your email. It is valid for 10 minutes.'
    ));
  } catch (error) {
    const message = typeof error === 'string'
      ? error
      : error?.message || uiText('Не удалось отправить код. Попробуйте позже.', 'Could not send the code. Try again later.');
    setFieldError(normalizedMode === 'register' ? 'register-auth-error' : 'login-auth-error', message);
    showToast(message, true);
  } finally {
    setAuthPending(false);
  }
}

async function handleLogin(event) {
  await requestEmailCode('login', event);
}

async function handleRegister(event) {
  await requestEmailCode('register', event);
}

async function handleEmailVerification() {
  if (state.authBusy) return;
  const email = pendingEmailAuth;
  const input = document.getElementById('email-verification-code');
  const code = String(input?.value || '').trim();
  const error = document.getElementById('email-code-error');
  if (!email) {
    if (error) {
      error.textContent = uiText('Сначала введите email.', 'Enter your email first.');
      error.classList.remove('hidden');
    }
    return;
  }
  if (!/^[0-9]{6}$/.test(code)) {
    if (error) {
      error.textContent = uiText('Введите шестизначный код из письма.', 'Enter the six-digit code from your email.');
      error.classList.remove('hidden');
    }
    input?.focus();
    return;
  }
  if (error) {
    error.textContent = '';
    error.classList.add('hidden');
  }
  setAuthPending(true);
  try {
    const result = await invoke('auth_verify_email_code', { email, code });
    if (!result?.user?.id) {
      throw new Error(uiText('Сервер не подтвердил вход.', 'The server did not confirm sign-in.'));
    }
    pendingEmailAuth = '';
    state.sessionEpoch += 1;
    state.user = result.user;
    setSubscription(result.subscription);
    showAppShell();
    showToast(uiText('Вход выполнен.', 'Signed in successfully.'));
  } catch (errorResult) {
    const message = typeof errorResult === 'string'
      ? errorResult
      : errorResult?.message || uiText('Код недействителен или истёк.', 'The code is invalid or expired.');
    if (error) {
      error.textContent = message;
      error.classList.remove('hidden');
    }
    input?.focus();
  } finally {
    setAuthPending(false);
  }
}

async function handleEmailCodeResend() {
  if (state.authBusy || !pendingEmailAuth) return;
  const error = document.getElementById('email-code-error');
  if (error) {
    error.textContent = '';
    error.classList.add('hidden');
  }
  setAuthPending(true);
  try {
    await invoke('auth_resend_email_code', { email: pendingEmailAuth });
    showToast(uiText('Если адрес доступен, новый код отправлен.', 'A new code has been sent if the address is eligible.'));
  } catch (errorResult) {
    const message = typeof errorResult === 'string'
      ? errorResult
      : errorResult?.message || uiText('Не удалось отправить код. Попробуйте позже.', 'Could not resend the code. Try again later.');
    if (error) {
      error.textContent = message;
      error.classList.remove('hidden');
    }
  } finally {
    setAuthPending(false);
  }
}

async function handleCopyAccountId() {
  const accountId = String(state.user?.id ?? '').trim();
  if (!accountId) return;
  const button = document.getElementById('btn-account-copy-id');
  if (button?.disabled) return;
  if (button) {
    button.disabled = true;
    button.setAttribute('aria-busy', 'true');
  }
  try {
    await writeTextToClipboard(accountId);
    showToast(uiText(I18N.ru.account_id_copied, I18N.en.account_id_copied));
  } catch {
    showToast(uiText(I18N.ru.account_id_copy_failed, I18N.en.account_id_copy_failed), true);
  } finally {
    if (button) {
      button.disabled = !String(state.user?.id ?? '').trim();
      button.setAttribute('aria-busy', 'false');
    }
  }
}

let tgPollingInterval = null;
let tgActiveToken = null;
let tgPollingGeneration = 0;
let tgPollingBusy = false;
let tgStarting = false;
let tgPollingFailures = 0;
const TG_SESSION_TIMEOUT_MS = 5 * 60 * 1000;
let tgPollingStartedAt = 0;

function cancelTelegramPolling() {
  const previousToken = tgActiveToken;
  tgActiveToken = null;
  tgPollingStartedAt = 0;
  if (previousToken) {
    void invoke('telegram_cancel_session', { sessionToken: previousToken }).catch(() => {});
  }
  tgPollingGeneration += 1;
  if (tgPollingInterval) clearInterval(tgPollingInterval);
  tgPollingInterval = null;
  tgPollingBusy = false;
}

async function handleGoogleAuth() {
  if (state.authBusy) return;
  setAuthPending(true);
  showToast(uiText('Откройте браузер для входа через Google.', 'Complete Google sign-in in your browser.'));
  try {
    // Rust receives OAuth code and ID token directly; only backend-verified
    // ByMeVPN user data crosses into the WebView.
    const result = await invoke('auth_google_desktop');
    if (!result?.user?.id) throw new Error('Сервер не подтвердил вход через Google.');
    state.sessionEpoch += 1;
    state.user = result.user;
    setSubscription(result.subscription);
    showAppShell();
    showToast(uiText('Вход через Google подтверждён.', 'Google sign-in complete.'));
    void refreshAccountSnapshot();
  } catch (error) {
    const message = typeof error === 'string' ? error : (error?.message || uiText(
      'Не удалось войти через Google.', 'Google sign-in failed.'
    ));
    showToast(message, true);
  } finally {
    setAuthPending(false);
  }
}

async function startTelegramAuthFlow() {
  if (tgStarting || state.authBusy) return;
  cancelTelegramPolling();
  tgStarting = true;
  updateNoPlanPresentation();
  const generation = tgPollingGeneration;
  try {
    const res = await invoke('telegram_create_session');
    if (generation !== tgPollingGeneration) return;
    if (!res?.session_token || !res?.bot_url) {
      throw new Error('Сервер не вернул сеанс Telegram');
    }
    tgActiveToken = res.session_token;
    tgPollingStartedAt = Date.now();
    openModal('modal-telegram');
    const statusEl = document.getElementById('tg-polling-status');
    if (statusEl) statusEl.textContent = uiText('Ожидаем подтверждение в Telegram...', 'Waiting for Telegram confirmation...');
    // All external URLs must pass the Rust allowlist. WebView window.open
    // must never bypass native link validation.
    const openTelegram = () => invoke('open_external_url', { url: res.bot_url });
    const reopenButton = document.getElementById('btn-tg-reopen');
    if (reopenButton) reopenButton.onclick = openTelegram;
    // A blocked browser launch must not strand the modal in a loading state.
    // Keep the session alive and allow the user to reopen the verified link.
    try {
      await openTelegram();
    } catch (_) {
      showToast(uiText('Браузер не открылся. Нажмите «Открыть Telegram» ещё раз.',
        'The browser did not open. Use Open Telegram to retry.'), true);
    }
    if (generation !== tgPollingGeneration) return;

    tgPollingFailures = 0;
    tgPollingInterval = setInterval(async () => {
      if (tgPollingBusy || generation !== tgPollingGeneration) return;
      if (Date.now() - tgPollingStartedAt >= TG_SESSION_TIMEOUT_MS) {
        cancelTelegramPolling();
        if (statusEl) statusEl.textContent = uiText(
          'Время ожидания истекло. Начните вход заново.',
          'Sign-in timed out. Start again.');
        return;
      }
      tgPollingBusy = true;
      try {
        const check = await invoke('telegram_check_session', { sessionToken: res.session_token });
        if (generation !== tgPollingGeneration) return;
        tgPollingFailures = 0;
        if (check && ['authenticated', 'approved', 'success'].includes(check.status)) {
          if (!check.auth?.user?.id) throw new Error('Telegram не вернул профиль пользователя');
          cancelTelegramPolling();
          state.sessionEpoch += 1;
          state.user = check.auth.user;
          setSubscription(check.auth.subscription);
          closeModal('modal-telegram');
          showAppShell();
          showToast('Вход через Telegram подтверждён');
          void refreshAccountSnapshot();
        } else if (check?.status === 'expired') {
          cancelTelegramPolling();
          if (statusEl) statusEl.textContent = uiText('Срок ссылки истёк. Начните вход снова.', 'The login link expired. Start again.');
        }
      } catch (err) {
        if (generation !== tgPollingGeneration) return;
        tgPollingFailures += 1;
        if (tgPollingFailures >= 3 && statusEl) {
          statusEl.textContent = uiText('Нет ответа сервера. Продолжаем проверку...', 'Server unavailable. Retrying...');
        }
      } finally {
        tgPollingBusy = false;
      }
    }, 1500);
  } catch (err) {
    if (generation === tgPollingGeneration) {
      showToast(typeof err === 'string' ? err : err?.message || 'Не удалось начать вход через Telegram', true);
    }
  } finally {
    tgStarting = false;
    updateNoPlanPresentation();
  }
}

async function handleLogout() {
  showConfirm(
    uiText('Выход из аккаунта', 'Sign out'),
    uiText('Вы уверены, что хотите выйти из ByMeVPN?', 'Sign out of ByMeVPN?'),
    async () => {
      if (state.connectionBusy || state.serverSwitchBusy) {
        showToast(uiText('Дождитесь завершения работы VPN', 'Wait for the VPN operation to finish.'), true);
        return;
      }
      try {
        // The Rust command also stops any tunnel the UI may have missed.
        await invoke('auth_logout');
      } catch (err) {
        showToast(uiText('Не удалось выйти. Проверьте, остановлен ли VPN.', 'Sign-out failed. Check whether VPN has stopped.'), true);
        return;
      }
      state.sessionEpoch += 1;
      cancelTelegramPolling();
      for (const interval of ['pollInterval', 'timerInterval']) {
        if (state[interval]) clearInterval(state[interval]);
        state[interval] = null;
      }
      state.vpnConnected = false;
      state.vpnVerified = false;
      state.vpnPhase = 'idle';
      state.reconnectPending = false;
      state.connectionError = null;
      state.vpnSequence += 1;
      state.metrics = { download_mbps: 0, upload_mbps: 0, ping_ms: 0 };
      state.servers = [];
      state.serversStale = false;
      try { localStorage.removeItem(SERVER_CATALOG_CACHE_KEY); } catch (_) { /* optional cache */ }
      state.devices = [];
      state.devicesRefreshGeneration += 1;
      state.devicesSupported = false;
      state.devicesLoaded = false;
      state.devicesUnavailable = false;
      state.devicesRefreshing = false;
      state.user = null;
      setSubscription(null);
      state.pendingCheckout = null;
      showAuthScreen('login');
      showToast('Вы вышли из системы');
    }
  );
}

async function handleDeleteAccount() {
  if (state.accountDeleteBusy) return;
  const epoch = state.sessionEpoch;
  const accountId = String(state.user?.id ?? '');
  if (!accountId) return;
  let generation;
  try {
    generation = await invoke('auth_session_generation');
    if (!Number.isSafeInteger(generation) || generation < 0) throw new Error('Invalid session');
  } catch (_) {
    if (epoch === state.sessionEpoch) showToast(uiText('Не удалось проверить сеанс. Войдите снова.', 'Could not verify your session. Sign in again.'), true);
    return;
  }
  if (epoch !== state.sessionEpoch || String(state.user?.id ?? '') !== accountId) return;
  showConfirm(
    uiText('Удалить аккаунт без возможности восстановления?', 'Permanently delete your account?'),
    uiText('Аккаунт и доступ к VPN будут удалены. Оплаченный срок не сохраняется. Финансовые записи могут сохраняться для расчётов и споров. Это действие нельзя отменить.',
      'Your account and VPN access will be deleted. Remaining paid time will be lost. Financial records may be retained for payments and disputes. This cannot be undone.'),
    async () => {
      if (epoch !== state.sessionEpoch || String(state.user?.id ?? '') !== accountId) return;
      if (state.accountDeleteBusy) return;
      if (state.connectionBusy || state.serverSwitchBusy) {
        showToast(uiText('Дождитесь завершения работы VPN', 'Wait for the VPN operation to finish.'), true);
        return;
      }
      state.accountDeleteBusy = true;
      try {
        await invoke('auth_delete_account', { generation });
        if (epoch !== state.sessionEpoch || String(state.user?.id ?? '') !== accountId) return;
        state.sessionEpoch += 1;
        cancelTelegramPolling();
        for (const interval of ['pollInterval', 'timerInterval']) {
          if (state[interval]) clearInterval(state[interval]);
          state[interval] = null;
        }
        state.vpnConnected = false;
        state.vpnVerified = false;
        state.vpnPhase = 'idle';
        state.reconnectPending = false;
        state.connectionError = null;
        state.vpnSequence += 1;
        state.metrics = { download_mbps: 0, upload_mbps: 0, ping_ms: 0 };
        state.user = null;
        setSubscription(null);
        state.devices = [];
        state.devicesRefreshGeneration += 1;
        state.devicesSupported = false;
        state.devicesLoaded = false;
        state.devicesUnavailable = false;
        state.devicesRefreshing = false;
        state.servers = [];
        state.serversStale = false;
        try { localStorage.removeItem(SERVER_CATALOG_CACHE_KEY); } catch (_) { /* optional cache */ }
        state.pendingCheckout = null;
        closeModal('modal-account-settings');
        showAuthScreen('login');
        showToast(uiText('Аккаунт удалён.', 'Account deleted.'));
      } catch (err) {
        if (epoch === state.sessionEpoch) {
          await checkVpnStatus();
          showToast(uiText('Не удалось подтвердить удаление. Попробуйте войти снова или обратитесь в поддержку.',
            'Deletion could not be confirmed. Try signing in again or contact support.'), true);
        }
      } finally {
        state.accountDeleteBusy = false;
      }
    }
  );
}

