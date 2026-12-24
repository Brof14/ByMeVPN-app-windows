'use strict';

// Settings Persistence
async function handleSettingChange(key, value) {
  const previous = state.settings[key];
  let startupChanged = false;
  try {
    if (key === 'autoStart') {
      await invoke('set_startup', { enabled: value });
      startupChanged = true;
    }
    await invoke('save_setting', { key, value });
    state.settings[key] = value;
    if (key === 'language') applyLanguage(value);
    if (key === 'backgroundUpdates') scheduleUpdateChecks();
    if (key === 'autoReconnect') {
      if (value && state.user && !state.vpnConnected && !state.pollInterval) startStatusPolling();
      if (!value && !state.vpnConnected && state.pollInterval) {
        clearInterval(state.pollInterval);
        state.pollInterval = null;
      }
      if (!value && state.vpnPhase === 'reconnecting') {
        state.reconnectPending = false;
        state.vpnPhase = 'idle';
        state.connectionError = null;
        updateVpnUi();
      }
    }
    showToast(key === 'bypassRu'
      ? uiText('Изменение маршрутизации применится при следующем подключении.',
        'Routing changes take effect on your next connection.')
      : uiText('Настройки сохранены', 'Settings saved.'));
  } catch (err) {
    // Persisting the preference can fail after changing the Windows registry.
    // Restore the previous startup state so the switch never lies.
    if (startupChanged) {
      await invoke('set_startup', { enabled: previous }).catch(() => {});
    }
    state.settings[key] = previous;
    applySettingsToUi();
    showToast(uiText('Не удалось сохранить настройку. Изменение отменено.',
      'Could not save this setting. The change was reverted.'), true);
  }
}

function applySettingsToUi() {
  const s = state.settings;
  const setAuto = document.getElementById('set-autostart');
  const setAutoConnect = document.getElementById('set-autoconnect');
  const setAutoReconnect = document.getElementById('set-autoreconnect');
  const setBg = document.getElementById('set-background');
  const setBackgroundUpdates = document.getElementById('set-background-updates');
  const setBypass = document.getElementById('set-bypass');
  const setDnsMode = document.getElementById('set-dns-mode');
  const setSplitTunnel = document.getElementById('set-split-tunnel');
  if (setSplitTunnel) setSplitTunnel.checked = s.splitTunneling === true;
  updateSplitTunnelSummary();
  updateSplitToolbar();

  if (setAuto) setAuto.checked = !!s.autoStart;
  if (setAutoConnect) setAutoConnect.checked = !!s.autoConnect;
  if (setAutoReconnect) setAutoReconnect.checked = s.autoReconnect !== false;
  if (setBg) setBg.checked = !!s.stayConnectedInBackground;
  if (setBackgroundUpdates) setBackgroundUpdates.checked = s.backgroundUpdates !== false;
  if (setBypass) setBypass.checked = !!s.bypassRu;
  if (setDnsMode) setDnsMode.value = s.dnsMode || 'cloudflare';

  applyLanguage(s.language || 'system');
}

// In-app updates. The native side reads the published release, verifies the
// installer and runs it, so nobody has to open GitHub: the UI only offers
// what the native check reports.
const UPDATE_CHECK_INTERVAL_MS = 30 * 60 * 1000;
let pendingUpdate = null;
let dismissedUpdateVersion = '';
let updateCheckTimer = null;
let updateProgressBound = false;
// The last real update step, so a repaint never falls back to "not started".
let updateProgressState = null;

function setUpdateStatus(message) {
  const status = document.getElementById('update-check-status');
  if (status) status.textContent = message;
}

function formatUpdateBytes(value) {
  const bytes = Number(value) || 0;
  if (bytes <= 0) return '';
  if (bytes >= 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024 / 1024).toFixed(2)} GB`;
  if (bytes >= 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

// The native side reports each real step with the bytes it has on disk, the
// installer size and the speed over the last second. Nothing here invents a
// percentage, and a step without a measurable share keeps the bar indeterminate.
function renderUpdateProgress(payload) {
  if (!payload) return;
  updateProgressState = {...updateProgressState, ...payload};
  const progress = document.getElementById('update-progress');
  const track = progress?.querySelector('.update-progress-track');
  const bar = document.getElementById('update-progress-bar');
  const detail = document.getElementById('update-progress-detail');
  const text = effectiveLanguage() === 'en' ? payload.en : payload.ru;
  if (typeof text === 'string' && text) {
    setUpdateStatus(text);
    const bannerText = document.getElementById('update-banner-text');
    if (bannerText && state.updateInstalling) bannerText.textContent = text;
  }
  if (!progress) return;
  progress.classList.remove('hidden');
  const total = Number(payload.total) || 0;
  const received = Number(payload.received) || 0;
  const percent = Math.max(0, Math.min(100, Number(payload.percent) || 0));
  const measurable = total > 0 && received > 0;
  progress.classList.toggle('is-indeterminate', !measurable);
  if (measurable) {
    if (bar) bar.style.width = `${percent}%`;
    track?.setAttribute('aria-valuenow', String(percent));
  } else {
    if (bar) bar.style.width = '0%';
    track?.setAttribute('aria-valuenow', '0');
  }
  if (detail) {
    const size = measurable
      ? `${formatUpdateBytes(received)} / ${formatUpdateBytes(total)}`
      : '';
    const speed = Number(payload.bytes_per_second) > 0
      ? `${formatUpdateBytes(payload.bytes_per_second)}/s`
      : '';
    const parts = [measurable ? `${percent}%` : '', size, speed].filter(Boolean);
    detail.textContent = parts.join(' · ');
  }
}

function bindUpdateProgress() {
  if (updateProgressBound) return;
  const listen = window.__TAURI__?.event?.listen;
  if (typeof listen !== 'function') return;
  updateProgressBound = true;
  const progress = listen('update-progress', event => renderUpdateProgress(event?.payload));
  if (progress && typeof progress.catch === 'function') {
    progress.catch(() => { updateProgressBound = false; });
  }
  // The native side reports the verified outcome of an attempt, including one
  // that finished while this window was closed for the installation.
  const outcome = listen('update-state', event => applyUpdateSnapshot(event?.payload, {notify: true}));
  if (outcome && typeof outcome.catch === 'function') outcome.catch(() => {});
}

function setUpdateBanner({title, text, tone = '', actions = false}) {
  const banner = document.getElementById('update-banner');
  if (!banner) return;
  banner.classList.toggle('hidden', false);
  banner.classList.toggle('is-error', tone === 'error');
  banner.classList.toggle('is-done', tone === 'done');
  const heading = document.getElementById('update-banner-title');
  const body = document.getElementById('update-banner-text');
  if (heading) heading.textContent = title;
  if (body) body.textContent = text;
  const buttons = document.getElementById('update-banner-actions');
  if (buttons) buttons.classList.toggle('hidden', !actions);
  const progress = document.getElementById('update-progress');
  if (!state.updateInstalling && progress) progress.classList.add('hidden');
}

// A finished attempt is shown only after the native side has verified the new
// version, the service and the pipe. "Installed" is never claimed by the UI
// because a command returned.
function applyUpdateSnapshot(snapshot, {notify = false} = {}) {
  const phase = String(snapshot?.phase || '');
  if (!phase || phase === 'idle') return;
  const version = String(snapshot?.version || '');
  if (phase === 'succeeded') {
    dismissedUpdateVersion = version;
    pendingUpdate = null;
    renderUpdateBanner();
    setUpdateBanner({
      title: uiText('Обновление установлено', 'The update is installed'),
      text: uiText(`ByMeVPN ${version} установлен и проверен.`,
        `ByMeVPN ${version} is installed and verified.`),
      tone: 'done',
      actions: false,
    });
    if (notify) showToast(uiText(`ByMeVPN обновлён до ${version}.`,
      `ByMeVPN was updated to ${version}.`));
    void acknowledgeUpdate();
    return;
  }
  if (phase === 'failed' || phase === 'rolled_back') {
    const message = String(snapshot?.message || '').trim() || uiText(
      'Обновление не установилось. Приложение продолжает работать.',
      'The update was not installed. The app keeps working.');
    setUpdateBanner({
      title: phase === 'rolled_back'
        ? uiText('Обновление отменено', 'The update was cancelled')
        : uiText('Обновление не установилось', 'The update failed'),
      text: message,
      tone: 'error',
      actions: !!pendingUpdate,
    });
    if (notify) showToast(message, true);
    void acknowledgeUpdate();
  }
}

async function acknowledgeUpdate() {
  try {
    await invoke('update_acknowledge');
  } catch (_) {
    // The record is only a notice; failing to clear it changes nothing else.
  }
}

function renderUpdateBanner() {
  const banner = document.getElementById('update-banner');
  if (!banner) return;
  const show = !!pendingUpdate && dismissedUpdateVersion !== pendingUpdate.version;
  banner.classList.toggle('hidden', !show);
  if (!show) return;
  if (state.updateInstalling) return;
  banner.classList.remove('is-error', 'is-done');
  const title = document.getElementById('update-banner-title');
  const text = document.getElementById('update-banner-text');
  if (title) title.textContent = uiText(`Доступно обновление ${pendingUpdate.version}`,
    `Update ${pendingUpdate.version} is available`);
  if (text) {
    const size = formatUpdateBytes(pendingUpdate.size);
    text.textContent = size
      ? uiText(`Приложение скачает и установит обновление само (${size}).`,
        `The app will download and install it by itself (${size}).`)
      : uiText('Приложение обновится само, ничего скачивать не нужно.',
        'The app updates itself; nothing to download.');
  }
  const buttons = document.getElementById('update-banner-actions');
  if (buttons) buttons.classList.remove('hidden');
  const progress = document.getElementById('update-progress');
  if (progress) progress.classList.add('hidden');
}

async function checkForUpdates({ manual = false } = {}) {
  if (manual) setUpdateStatus(uiText('Проверяем обновления…', 'Checking for updates…'));
  try {
    const update = await invoke('update_check');
    if (update && update.version) {
      if (pendingUpdate?.version !== update.version) dismissedUpdateVersion = '';
      pendingUpdate = update;
      setUpdateStatus(uiText(`Доступна версия ${update.version}`, `Version ${update.version} is available`));
      renderUpdateBanner();
    } else {
      pendingUpdate = null;
      setUpdateStatus(uiText('Установлена последняя версия', 'You are on the latest version'));
      renderUpdateBanner();
    }
    return update;
  } catch (error) {
    // A background check never interrupts the user; a manual one explains itself.
    if (manual) {
      setUpdateStatus(uiText('Не удалось проверить обновления', 'Could not check for updates'));
      showToast(error?.message || uiText('Не удалось проверить обновления', 'Could not check for updates'), true);
    }
    return null;
  }
}

async function installAvailableUpdate() {
  if (!pendingUpdate || state.updateInstalling) return;
  const button = document.getElementById('btn-update-install');
  state.updateInstalling = true;
  updateProgressState = null;
  bindUpdateProgress();
  if (button) {
    button.disabled = true;
    button.textContent = uiText('Обновляем…', 'Updating…');
  }
  const later = document.getElementById('btn-update-later');
  if (later) later.disabled = true;
  renderUpdateBanner();
  setUpdateBanner({
    title: uiText(`Обновляем ByMeVPN до ${pendingUpdate.version}`,
      `Updating ByMeVPN to ${pendingUpdate.version}`),
    text: uiText('Загрузка начнётся сейчас. Это окно само откроется снова.',
      'The download starts now. This window reopens by itself.'),
    actions: false,
  });
  setUpdateStatus(uiText('Скачиваем обновление…', 'Downloading the update…'));
  try {
    // Resolves only once the helper has confirmed it owns the installation, so
    // the window is never closed by a download or verification that failed.
    await invoke('update_install', { version: pendingUpdate.version });
    const title = document.getElementById('update-banner-title');
    const text = document.getElementById('update-banner-text');
    if (title) title.textContent = uiText('Устанавливаем обновление',
      'Installing the update');
    if (text) {
      text.textContent = uiText('Приложение сейчас закроется, установит обновление и запустится снова само.',
        'The app will close, install the update and start again by itself.');
    }
    setUpdateStatus(uiText('Передаём установку…', 'Handing over to the installer…'));
  } catch (error) {
    state.updateInstalling = false;
    if (button) {
      button.disabled = false;
      button.textContent = uiText('Обновить', 'Update');
    }
    if (later) later.disabled = false;
    setUpdateStatus(uiText('Обновление не установилось', 'The update was not installed'));
    showToast(error?.message || uiText('Не удалось установить обновление.',
      'Could not install the update.'), true);
    renderUpdateBanner();
  }
}

function dismissUpdateBanner() {
  dismissedUpdateVersion = pendingUpdate?.version || '';
  renderUpdateBanner();
}

// The stored outcome of the last attempt, so a window that opens after an
// installation reports what happened instead of looking untouched.
async function loadUpdateOutcome() {
  try {
    const snapshot = await invoke('update_status');
    applyUpdateSnapshot(snapshot, {notify: true});
  } catch (_) {
    // Without the record the window simply shows no update notice.
  }
}

function scheduleUpdateChecks() {
  if (updateCheckTimer) {
    clearInterval(updateCheckTimer);
    updateCheckTimer = null;
  }
  bindUpdateProgress();
  void loadUpdateOutcome();
  if (state.settings.backgroundUpdates === false) return;
  void checkForUpdates();
  updateCheckTimer = setInterval(() => { void checkForUpdates(); }, UPDATE_CHECK_INTERVAL_MS);
}

function applyLanguage(lang) {
  document.querySelectorAll('.lang-btn').forEach(btn => {
    const selected = btn.dataset.lang === lang;
    btn.classList.toggle('active', selected);
    btn.setAttribute('aria-pressed', String(selected));
  });
  const currentLanguageLabel = document.getElementById('current-language-label');
  if (currentLanguageLabel) {
    currentLanguageLabel.textContent = lang === 'ru' ? 'Русский'
      : lang === 'en' ? 'English'
      : (effectiveLanguage() === 'en' ? 'System' : 'Системный');
  }

  const resolved = lang === 'system' ? effectiveLanguage() : lang;
  const dict = I18N[resolved] || I18N.ru;
  document.documentElement.lang = resolved === 'en' ? 'en' : 'ru';
  const version = document.querySelector?.('.version-num');
  if (version?.dataset.appVersion) {
    version.textContent = uiText('Версия ', 'Version ') + version.dataset.appVersion;
  }
  document.querySelectorAll('[data-i18n]').forEach(el => {
    const value = dict[el.dataset.i18n];
    if (typeof value === 'string') el.textContent = value;
  });
  document.querySelectorAll('[data-i18n-placeholder]').forEach(el => {
    const value = dict[el.dataset.i18nPlaceholder];
    if (typeof value === 'string') el.placeholder = value;
  });
  document.querySelectorAll('[data-i18n-title]').forEach(el => {
    const value = dict[el.dataset.i18nTitle];
    if (typeof value === 'string') {
      el.title = value;
      el.setAttribute('aria-label', value);
    }
  });

  // Recompute dynamic server/account/status labels as well as static titles.
  switchTab(state.currentTab);
  updateVpnUi();
  updateSubscriptionUi();
  updateDevicesUi();
  updatePricingMatrixUi();
  renderServersList();
}

