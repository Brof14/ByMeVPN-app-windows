'use strict';

// Refresh Account Snapshot
let accountSnapshotInFlight = null;

async function refreshAccountSnapshot(notify = false) {
  if (!state.user) return;
  const epoch = state.sessionEpoch;
  const pending = accountSnapshotInFlight;
  if (pending?.epoch === epoch) {
    // Startup, window focus, subscription expiry and the retry button can all
    // request a snapshot at once. Coalesce them into one request instead of
    // racing device generations and discarding each other's result.
    if (notify) pending.notify = true;
    return pending.promise;
  }
  const entry = { epoch, notify, promise: null };
  entry.promise = performAccountSnapshot(entry);
  accountSnapshotInFlight = entry;
  try {
    return await entry.promise;
  } finally {
    if (accountSnapshotInFlight === entry) accountSnapshotInFlight = null;
  }
}

function isSessionExpiredError(err) {
  const message = String(typeof err === 'string' ? err : err?.message || '');
  return /Сеанс истёк|session (?:has )?expired|Сначала войдите|HTTP 401/i.test(message);
}

async function performAccountSnapshot(entry) {
  const { epoch } = entry;
  const devicesGeneration = ++state.devicesRefreshGeneration;
  state.devicesRefreshing = true;
  updateDevicesUi();
  state.subscriptionRefreshCount += 1;
  if (!state.subscription || state.subscription.status === 'unknown' || subscriptionExpired(state.subscription)) {
    updateVpnUi();
  }
  try {
    const data = await invoke('account_snapshot');
    if (epoch !== state.sessionEpoch) return;
    if (data) {
      if (data.user) state.user = data.user;
      if (data.subscription) setSubscription(data.subscription);
      if (devicesGeneration === state.devicesRefreshGeneration) {
        const devicesAvailable = data.devices_supported !== false && Array.isArray(data.devices);
        state.devices = devicesAvailable ? data.devices : [];
        state.devicesSupported = devicesAvailable;
        state.devicesUnavailable = !devicesAvailable;
        state.devicesLoaded = true;
      }
      updateUserUi();
      updateSubscriptionUi();
      updateDevicesUi();
      updateVpnUi();
      if (entry.notify) showToast('Данные аккаунта обновлены');
    } else if (devicesGeneration === state.devicesRefreshGeneration) {
      state.devices = [];
      state.devicesSupported = false;
      state.devicesUnavailable = true;
      state.devicesLoaded = true;
      updateDevicesUi();
    }
  } catch (err) {
    if (epoch === state.sessionEpoch && isSessionExpiredError(err)) {
      // Only an explicit rejection from the server ends the session. A
      // network outage keeps the signed-in shell and every VPN control.
      expireSessionToLogin();
      return;
    }
    if (epoch === state.sessionEpoch && devicesGeneration === state.devicesRefreshGeneration) {
      state.devices = [];
      state.devicesSupported = false;
      state.devicesUnavailable = true;
      state.devicesLoaded = true;
      updateDevicesUi();
    }
    if (entry.notify && epoch === state.sessionEpoch) {
      showToast(typeof err === 'string' ? err : 'Не удалось обновить аккаунт', true);
    }
  } finally {
    state.subscriptionRefreshCount = Math.max(0, state.subscriptionRefreshCount - 1);
    if (epoch === state.sessionEpoch) {
      if (devicesGeneration === state.devicesRefreshGeneration) {
        state.devicesRefreshing = false;
        updateDevicesUi();
      }
      updateVpnUi();
    }
  }
}

// External Links
async function handleOpenTelegramSupport() {
  const url = 'https://t.me/ByMeVPNSupportBot';
  await invoke('open_external_url', { url }).catch(() => showToast(uiText(
    'Не удалось открыть Telegram. Напишите на support@bymevpn.com.',
    'Could not open Telegram. Email support@bymevpn.com.'
  ), true));
}

async function writeTextToClipboard(text) {
  if (typeof navigator.clipboard?.writeText === 'function') {
    try {
      await navigator.clipboard.writeText(text);
      return;
    } catch (_) {
      // Fall through to the WebView-compatible copy command.
    }
  }
  if (typeof document.execCommand !== 'function' || !document.body) {
    throw new Error('Clipboard unavailable');
  }
  const previousFocus = document.activeElement;
  const area = document.createElement('textarea');
  area.value = text;
  area.setAttribute('readonly', '');
  area.style.position = 'fixed';
  area.style.opacity = '0';
  area.style.pointerEvents = 'none';
  document.body.appendChild(area);
  try {
    area.focus();
    area.select();
    if (!document.execCommand('copy')) throw new Error('Clipboard copy failed');
  } finally {
    area.remove();
    previousFocus?.focus?.({ preventScroll: true });
  }
}

async function handleOpenSupportEmail() {
  try {
    await invoke('open_support_email', { isRussian: effectiveLanguage() === 'ru' });
  } catch {
    try {
      await writeTextToClipboard('support@bymevpn.com');
      showToast(uiText(
        'Адрес поддержки скопирован: support@bymevpn.com',
        'Support address copied: support@bymevpn.com'
      ));
    } catch {
      showToast(uiText(
        'Не удалось открыть почту. Адрес поддержки: support@bymevpn.com.',
        'Could not open an email app. Contact support@bymevpn.com.'
      ), true);
    }
  }
}

// Modal Helpers
let activeModalId = null;
let focusBeforeModal = null;
const modalFocusableSelector = 'button:not([disabled]), a[href], input:not([disabled]), select:not([disabled]), [tabindex="0"]';

function openModal(id) {
  const modal = document.getElementById(id);
  if (!modal) return;
  if (id === 'modal-faq') setFaqExpandedIndex(null);
  if (!activeModalId) focusBeforeModal = document.activeElement;
  activeModalId = id;
  modal.classList.remove('hidden');
  const dialog = modal.querySelector?.('.modal-window');
  if (dialog) {
    dialog.setAttribute('role', 'dialog');
    dialog.setAttribute('aria-modal', 'true');
  }
  const initial = modal.querySelector?.(modalFocusableSelector);
  initial?.focus();
}

let confirmActionLocked = false;

function closeModal(id) {
  if (id === 'modal-confirm' && confirmActionLocked) return;
  if (id === 'modal-telegram') cancelTelegramPolling();
  if (id === 'modal-confirm') {
    const btn = document.getElementById('btn-confirm-accept');
    if (btn) btn.onclick = null;
  }
  document.getElementById(id)?.classList.add('hidden');
  if (activeModalId === id) {
    activeModalId = null;
    const target = focusBeforeModal;
    focusBeforeModal = null;
    if (target?.isConnected) target.focus();
  }
}

function handleModalKeyboard(event) {
  if (!activeModalId) return;
  const modal = document.getElementById(activeModalId);
  if (!modal || modal.classList.contains('hidden')) return;
  if (event.key === 'Escape') {
    event.preventDefault();
    closeModal(activeModalId);
    return;
  }
  if (event.key !== 'Tab') return;
  const controls = Array.from(modal.querySelectorAll(modalFocusableSelector))
    .filter(el => el.getClientRects().length > 0);
  if (!controls.length) { event.preventDefault(); return; }
  const first = controls[0];
  const last = controls[controls.length - 1];
  if (event.shiftKey && (document.activeElement === first || !modal.contains(document.activeElement))) {
    event.preventDefault();
    last.focus();
  } else if (!event.shiftKey && (document.activeElement === last || !modal.contains(document.activeElement))) {
    event.preventDefault();
    first.focus();
  }
}

function showConfirm(title, desc, onConfirm, acceptLabel = uiText('Подтвердить', 'Confirm'), options = {}) {
  document.getElementById('confirm-title').textContent = title;
  document.getElementById('confirm-desc').textContent = desc;
  const modal = document.getElementById('modal-confirm');
  const acceptBtn = document.getElementById('btn-confirm-accept');
  const dismissButtons = modal?.querySelectorAll?.('[data-close-modal="modal-confirm"]') || [];
  acceptBtn.disabled = false;
  acceptBtn.textContent = acceptLabel;
  
  acceptBtn.onclick = async () => {
    if (acceptBtn.disabled) return;
    if (!options.keepOpenWhileBusy) {
      closeModal('modal-confirm');
      await onConfirm();
      return;
    }

    confirmActionLocked = true;
    acceptBtn.disabled = true;
    acceptBtn.setAttribute('aria-busy', 'true');
    acceptBtn.textContent = options.busyLabel || '…';
    dismissButtons.forEach(button => { button.disabled = true; });
    try {
      await onConfirm();
    } finally {
      confirmActionLocked = false;
      acceptBtn.disabled = false;
      acceptBtn.removeAttribute('aria-busy');
      dismissButtons.forEach(button => { button.disabled = false; });
      closeModal('modal-confirm');
    }
  };
  openModal('modal-confirm');
}

function openLegalModal(type) {
  const modal = document.getElementById('modal-legal');
  const title = document.getElementById('legal-modal-title');
  const body = document.getElementById('legal-modal-body');
  if (!modal || !title || !body) return;
  const en = effectiveLanguage() === 'en';

  if (type === 'about') {
    const version = document.querySelector?.('.version-num')?.dataset?.appVersion;
    title.textContent = 'ByMeVPN';
    body.textContent = `${version ? uiText('Версия ', 'Version ') + version + '. ' : ''}${uiText('Для связи: ', 'Contact: ')}support@bymevpn.com`;
    openModal('modal-legal');
    return;
  }

  // This is a concise in-app explanation, not a fabricated audited privacy
  // policy or a substitute for formally published terms.
  if (type === 'privacy') {
    title.textContent = uiText('Конфиденциальность и обработка данных', 'Privacy and data handling');
    body.innerHTML = en ? `
      <p><strong>About this notice</strong> This is an in-app summary, not a replacement for the full published privacy policy.</p>
      <p><strong>Account</strong> Login tokens are stored in Windows Credential Manager. Your account, subscription and device details are provided by the ByMeVPN backend.</p>
      <p><strong>VPN traffic</strong> Xray routes eligible traffic through the selected VPN endpoint. Local routing exceptions may send supported Russian services directly, if enabled.</p>
      <p><strong>Verification</strong> Comprehensive DNS, IPv6 and server logging claims have not been independently verified. No unqualified zero-logs or total anonymity guarantee is made.</p>
      <p><strong>Contact</strong> Use ByMeVPN Support in Telegram for privacy or data requests.</p>
    ` : `
      <p><strong>Об этом уведомлении</strong> Это краткое описание, не заменяющее полную опубликованную политику конфиденциальности.</p>
      <p><strong>Аккаунт</strong> Токены входа хранятся в Windows Credential Manager. Данные аккаунта, подписки и устройств поступают с сервера ByMeVPN.</p>
      <p><strong>VPN-трафик</strong> Xray направляет подходящий трафик через выбранный VPN-сервер. При включённом обходе поддерживаемые российские сервисы могут открываться напрямую.</p>
      <p><strong>Проверка</strong> Полная защита DNS/IPv6 и серверная политика логирования ещё не прошли независимую проверку. Гарантии абсолютной анонимности или Zero Logs не заявляются.</p>
      <p><strong>Обращения</strong> По вопросам персональных данных используйте поддержку ByMeVPN в Telegram.</p>
    `;
  } else {
    title.textContent = uiText('Условия использования — кратко', 'Terms of service — summary');
    body.innerHTML = en ? `
      <p><strong>About this notice</strong> This in-app summary is informational and does not replace the formally published service terms.</p>
      <p><strong>Service</strong> ByMeVPN provides encrypted VPN tunneling where supported by the selected network and server; availability and security depend on the real connection.</p>
      <p><strong>Plans and payment</strong> The backend sets the exact total price, access duration and number of devices before checkout. Payment is confirmed only by the provider and server.</p>
      <p><strong>Renewal and refunds</strong> Review the actual checkout conditions. Until account controls are implemented, contact support about renewal, cancellation or refund requests.</p>
      <p><strong>Acceptable use</strong> Do not use this service for illegal activities, spam, malware or network attacks.</p>
    ` : `
      <p><strong>Об этом уведомлении</strong> Информация носит справочный характер и не заменяет опубликованные условия использования сервиса.</p>
      <p><strong>Услуга</strong> ByMeVPN предоставляет шифрованное VPN-подключение при поддержке выбранной сети и сервера; доступность зависит от фактического соединения.</p>
      <p><strong>Тарифы и оплата</strong> Сервер сообщает полную цену, срок доступа и число устройств до оплаты. Оплата подтверждается платёжным провайдером и сервером.</p>
      <p><strong>Продление и возвраты</strong> Ознакомьтесь с условиями оплаты. Пока управление не реализовано, обратитесь в поддержку по вопросам продления, отмены и возвратов.</p>
      <p><strong>Использование</strong> Запрещены незаконная деятельность, спам, вредоносное ПО и сетевые атаки.</p>
    `;
  }
  openModal('modal-legal');
}

function showToast(text, isError = false) {
  text = localizedToast(text);
  const toast = document.getElementById('toast-notify');
  if (!toast) return;
  toast.textContent = text;
  toast.className = `toast-popup show ${isError ? 'error' : ''}`;
  clearTimeout(toast._timeout);
  toast._timeout = setTimeout(() => {
    toast.className = 'toast-popup';
  }, 3200);
}

