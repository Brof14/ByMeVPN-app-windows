import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';

const source = readFileSync(new URL('../ui/features/settings/controller.js', import.meta.url), 'utf8');

function createHarness(options = {}) {
  const calls = [];
  const controls = Object.fromEntries([
    'set-autostart', 'set-autoconnect', 'set-auto-reconnect', 'set-background',
    'set-bypass', 'set-dns-mode', 'set-adblock', 'set-split-tunnel'
  ].map(id => [id, { checked: false, value: '' }]));
  const document = { getElementById: id => controls[id] || null };
  const state = {
    vpnConnected: options.connected === true,
    autoReconnectPending: options.pending === true,
    connectionError: null,
    settings: {
      autoStart: false,
      autoConnect: false,
      autoReconnect: true,
      stayConnectedInBackground: true,
      bypassRu: true,
      adBlock: 'recommended',
      dnsMode: 'cloudflare',
      splitTunneling: false,
      language: 'system'
    }
  };
  const invoke = async (command, args) => {
    calls.push({ command, args });
    if (options.failSave && command === 'save_setting') throw new Error('settings unavailable');
    if (options.failStartup && command === 'set_startup' && args.enabled === true) {
      throw new Error('registry unavailable');
    }
    return null;
  };
  const effects = { reconnectCancel: [], reconnectStart: 0, updateVpn: 0, splitSummary: 0, splitToolbar: 0, language: [], schedule: 0, toast: [] };
  const autoReconnectController = {
    cancel: reason => effects.reconnectCancel.push(reason),
    start: () => { effects.reconnectStart += 1; return true; }
  };
  const uiText = (ru, en) => options.language === 'en' ? en : ru;
  const I18N = {
    ru: { auto_reconnect_manual: 'Нажмите, чтобы подключиться снова' },
    en: { auto_reconnect_manual: 'Click to connect again' }
  };
  const context = createContext({ window: {} });
  runInContext(source, context);
  const controller = context.window.ByMeVPNSettingsController.create({
    state, invoke, document, uiText, I18N, autoReconnectController,
    updateVpnUi: () => { effects.updateVpn += 1; },
    updateSplitTunnelSummary: () => { effects.splitSummary += 1; },
    updateSplitToolbar: () => { effects.splitToolbar += 1; },
    applyLanguage: lang => effects.language.push(lang),
    scheduleUpdateChecks: () => { effects.schedule += 1; },
    showToast: (...args) => effects.toast.push(args)
  });
  return { controller, calls, state, controls, effects };
}

test('autostart registry state is rolled back when saving the setting fails', async () => {
  const h = createHarness({ failSave: true });
  await h.controller.handleSettingChange('autoStart', true);
  assert.deepEqual(h.calls.filter(x => x.command === 'set_startup').map(x => x.args.enabled), [true, false]);
  assert.equal(h.state.settings.autoStart, false);
  assert.equal(h.controls['set-autostart'].checked, false);
  assert.equal(h.effects.toast.length, 1);
});

test('auto-reconnect off cancels pending retries and clears the pending view state', async () => {
  const h = createHarness({ pending: true });
  await h.controller.handleSettingChange('autoReconnect', false);
  assert.deepEqual(h.effects.reconnectCancel, ['disabled']);
  assert.equal(h.state.autoReconnectPending, false);
  assert.equal(h.state.settings.autoReconnect, false);
  assert.match(h.state.connectionError, /Нажмите/);
  assert.equal(h.effects.updateVpn, 1);
});

test('enabling auto-reconnect resumes a pending retry without starting it when connected', async () => {
  const pending = createHarness({ pending: true });
  await pending.controller.handleSettingChange('autoReconnect', true);
  assert.equal(pending.effects.reconnectStart, 1);

  const connected = createHarness({ connected: true, pending: true });
  await connected.controller.handleSettingChange('autoReconnect', true);
  assert.equal(connected.effects.reconnectStart, 0);
});

test('applySettingsToUi updates the Android-aligned preference controls from one state snapshot', () => {
  const h = createHarness();
  Object.assign(h.state.settings, {
    autoStart: true,
    autoConnect: true,
    autoReconnect: false,
    stayConnectedInBackground: false,
    bypassRu: false,
    adBlock: 'none',
    dnsMode: 'google',
    splitTunneling: true,
    language: 'en'
  });
  h.controller.applySettingsToUi();
  assert.equal(h.controls['set-autostart'].checked, true);
  assert.equal(h.controls['set-autoconnect'].checked, true);
  assert.equal(h.controls['set-auto-reconnect'].checked, false);
  assert.equal(h.controls['set-background'].checked, false);
  assert.equal(h.controls['set-bypass'].checked, false);
  assert.equal(h.controls['set-adblock'].checked, false);
  assert.equal(h.controls['set-dns-mode'].value, 'google');
  assert.equal(h.controls['set-split-tunnel'].checked, true);
  assert.deepEqual(h.effects.language, ['en']);
  assert.equal(h.effects.splitSummary, 1);
  assert.equal(h.effects.splitToolbar, 1);
});

test('routing preference changes are persisted without claiming immediate cutover', async () => {
  const h = createHarness();
  await h.controller.handleSettingChange('bypassRu', false);
  assert.equal(h.calls[0].command, 'save_setting');
  assert.equal(h.calls[0].args.key, 'bypassRu');
  assert.equal(h.calls[0].args.value, false);
  assert.match(h.effects.toast[0][0], /следующем подключении/);
});
