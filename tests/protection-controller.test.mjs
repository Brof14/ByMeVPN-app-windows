import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';

const source = readFileSync(new URL('../ui/features/protection/controller.js', import.meta.url), 'utf8');

function createHarness(options = {}) {
  const calls = [];
  const input = { checked: false, disabled: false };
  const label = { textContent: '' };
  const serviceLabel = { textContent: '' };
  const document = {
    getElementById(id) {
      return id === 'set-killswitch' ? input
        : id === 'killswitch-status' ? label
          : id === 'service-status' ? serviceLabel : null;
    }
  };
  const state = {
    vpnConnected: options.connected === true,
    killSwitchStatus: null,
    settings: { killSwitch: options.preference === true }
  };
  const status = options.status || {
    vpn: { connected: false, state: 'idle', routes_v4: false, ipv6_protected: false, dns_servers: 0 },
    kill_switch: { state: 'disabled', requested: false, blocking: false },
    filters: { installed: 0, expected: 0, verified: true }
  };
  const invoke = async (command, args) => {
    calls.push({ command, args });
    if (command === 'kill_switch_status') {
      if (options.statusFails) throw new Error('service unavailable');
      return options.refreshStatus || status;
    }
    if (command === 'service_status') {
      if (options.refreshFails) throw new Error('service unavailable');
      return options.refreshStatus || status;
    }
    if (command === 'kill_switch_set') {
      if (options.setFails) throw new Error('could not change filters');
      return status;
    }
    if (command === 'save_setting') {
      if (options.saveFails) throw new Error('settings store unavailable');
      return null;
    }
    throw new Error('unexpected command: ' + command);
  };
  const text = (ru, en) => options.language === 'en' ? en : ru;
  const I18N = {
    ru: {
      killswitch_active: 'Защита включена',
      killswitch_next_connect: 'Защита включится при следующем подключении VPN.',
      killswitch_arming: 'Включаем защиту…',
      killswitch_off: 'Защита выключена',
      killswitch_recovering: 'Восстанавливаем защиту…',
      killswitch_failed: 'Ошибка защиты',
      killswitch_recovery: 'Требуется восстановление защиты',
      killswitch_unavailable: 'Служба защиты недоступна',
      service_unavailable: 'Служба недоступна',
      service_connected: 'Подключён',
      service_failed: 'Ошибка',
      service_ready: 'Готов',
      service_ipv4_inside: 'IPv4 через VPN',
      service_ipv4_outside: 'IPv4 вне VPN',
      service_ipv6_inside: 'IPv6 через VPN',
      service_ipv6_outside: 'IPv6 вне VPN',
      service_dns_inside: 'DNS через VPN',
      service_dns_outside: 'DNS вне VPN'
    },
    en: {}
  };
  const toasts = [];
  const showToast = (...args) => toasts.push(args);
  const context = createContext({ window: {} });
  runInContext(source, context);
  const controller = context.window.ByMeVPNProtectionController.create({
    state, invoke, document, uiText: text, I18N, showToast
  });
  return { controller, calls, state, input, label, serviceLabel, toasts, status };
}

test('disconnected Kill Switch preference persists without requiring a live service', async () => {
  const h = createHarness({ statusFails: true });
  await h.controller.setKillSwitchEnabled(true);
  assert.equal(h.state.settings.killSwitch, true);
  assert.equal(h.calls.some(call => call.command === 'kill_switch_set'), false);
  assert.equal(h.calls.some(call => call.command === 'save_setting' && call.args.value === true), true);
  assert.equal(h.input.checked, true);
  assert.match(h.label.textContent, /включится при следующем подключении/);
  assert.equal(h.input.disabled, false);
});

test('enabling while the service is starting is applied to that same tunnel', async () => {
  const status = {
    vpn: { connected: false, state: 'starting', routes_v4: false, ipv6_protected: false, dns_servers: 0 },
    kill_switch: { state: 'disabled', requested: false, blocking: false },
    filters: { installed: 0, expected: 0, verified: true }
  };
  const h = createHarness({ status });
  await h.controller.setKillSwitchEnabled(true);
  const setIndex = h.calls.findIndex(call => call.command === 'kill_switch_set' && call.args.enabled === true);
  const saveIndex = h.calls.findIndex(call => call.command === 'save_setting');
  assert.ok(setIndex >= 0);
  assert.ok(saveIndex > setIndex);
  assert.equal(h.state.settings.killSwitch, true);
});

test('enabling while connected changes WFP before persisting the preference', async () => {
  const h = createHarness({ connected: true });
  await h.controller.setKillSwitchEnabled(true);
  const setIndex = h.calls.findIndex(call => call.command === 'kill_switch_set');
  const saveIndex = h.calls.findIndex(call => call.command === 'save_setting');
  assert.ok(setIndex >= 0);
  assert.ok(saveIndex > setIndex);
  assert.equal(h.state.settings.killSwitch, true);
});

test('persistence failure rolls back the live kernel state and preference', async () => {
  const h = createHarness({ connected: true, saveFails: true });
  await h.controller.setKillSwitchEnabled(true);
  const setCalls = h.calls.filter(call => call.command === 'kill_switch_set');
  assert.deepEqual(setCalls.map(call => call.args.enabled), [true, false]);
  assert.equal(h.state.settings.killSwitch, false);
  assert.equal(h.toasts.length, 1);
});

test('disabling always asks the service to remove owned filters', async () => {
  const h = createHarness({ preference: true });
  await h.controller.setKillSwitchEnabled(false);
  assert.equal(h.calls.some(call => call.command === 'kill_switch_set' && call.args.enabled === false), true);
  assert.equal(h.state.settings.killSwitch, false);
});

test('one service snapshot updates both settings rows and exposes the preference separately from kernel state', async () => {
  const h = createHarness({ preference: true });
  const result = await h.controller.refreshAdvancedStatus();
  assert.equal(result, h.status);
  assert.equal(h.state.killSwitchStatus, h.status);
  assert.equal(h.input.checked, true);
  // A verified, responsive service with Kill Switch disabled is not an
  // unavailable service. The preference remains editable while disconnected.
  assert.equal(h.input.disabled, false);
  assert.match(h.label.textContent, /включится при следующем подключении/);
  assert.match(h.serviceLabel.textContent, /IPv4 вне VPN/);
});

test('service status failure disables the control but retains the saved preference', async () => {
  const h = createHarness({ preference: true, refreshFails: true });
  const result = await h.controller.refreshAdvancedStatus();
  assert.equal(result, null);
  assert.equal(h.input.checked, true);
  assert.equal(h.input.disabled, true);
  assert.match(h.label.textContent, /недоступна/);
});
