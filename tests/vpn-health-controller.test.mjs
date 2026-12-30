import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';

const source = readFileSync(new URL('../ui/features/vpn/health-controller.js', import.meta.url), 'utf8');

function createHarness(options = {}) {
  const calls = [];
  const intervals = [];
  const cleared = [];
  const listeners = {};
  const timer = { textContent: '' };
  const document = {
    hidden: options.hidden === true,
    addEventListener: (name, callback) => { listeners[name] = callback; },
    getElementById: id => id === 'vpn-live-timer' ? timer : null
  };
  const state = {
    user: null, vpnConnected: options.connected === true, vpnVerified: false,
    connectionBusy: false, sessionEpoch: 1, vpnSequence: 1, statusMisses: 0,
    timerInterval: null, pollInterval: null, pollBusy: false, pollFailures: 0,
    autoReconnectPending: false, drops: 0, connectedSeconds: 0,
    vpnPhase: 'idle', connectionError: null, settings: { autoReconnect: true },
    metrics: null
  };
  const replies = [...(options.replies || [])];
  const invoke = async command => {
    calls.push(command);
    if (options.failStatus && command === 'vpn_status') throw new Error('offline');
    if (command === 'vpn_status') return replies.length ? replies.shift() : { connected: false };
    return null;
  };
  const reconnect = { active: true, starts: 0, start() { this.starts += 1; return true; } };
  const effects = { ui: 0, accountRefresh: 0 };
  const context = createContext({ window: {} });
  runInContext(source, context);
  const controller = context.window.ByMeVPNVpnHealthController.create({
    state, invoke, document, uiText: (ru, en) => ru,
    I18N: { ru: {
      auto_reconnect_retry: 'Восстанавливаем соединение…',
      auto_reconnect_manual: 'Нажмите, чтобы подключиться снова'
    }, en: {} },
    updateVpnUi: () => { effects.ui += 1; },
    autoReconnectController: reconnect,
    refreshAccountSnapshot: () => { effects.accountRefresh += 1; },
    setIntervalFn: (callback, delay) => {
      const job = { callback, delay, id: intervals.length + 1 };
      intervals.push(job);
      return job;
    },
    clearIntervalFn: job => cleared.push(job)
  });
  return { controller, state, intervals, cleared, listeners, timer, calls, reconnect, effects, document };
}

test('VPN status requires two consecutive misses before handling a drop', async () => {
  const h = createHarness({
    connected: true,
    replies: [
      { connected: false, proof: 'tun_no_traffic' },
      { connected: false, proof: 'tun_no_traffic' }
    ]
  });
  await h.controller.checkVpnStatus();
  assert.equal(h.state.vpnConnected, true);
  assert.equal(h.state.statusMisses, 1);
  await h.controller.checkVpnStatus();
  assert.equal(h.state.vpnConnected, false);
  assert.equal(h.state.statusMisses, 0);
  assert.equal(h.state.drops, 1);
  assert.equal(h.state.autoReconnectPending, true);
  assert.equal(h.reconnect.starts, 1);
  assert.match(h.state.connectionError, /Восстанавливаем/);
});

test('status request failures do not mark the VPN as disconnected', async () => {
  const h = createHarness({ connected: true, failStatus: true });
  await h.controller.checkVpnStatus();
  assert.equal(h.state.vpnConnected, true);
  assert.equal(h.state.drops, 0);
});

test('visibility lifecycle pauses polling/timer and restores both for a live session', () => {
  const h = createHarness({ connected: true });
  h.state.pollInterval = { id: 90 };
  h.state.timerInterval = { id: 91 };
  h.document.hidden = true;
  h.listeners.visibilitychange();
  assert.equal(h.state.pollInterval, null);
  assert.equal(h.state.timerInterval, null);
  assert.equal(h.cleared.length, 2);

  h.state.user = { id: 'user' };
  h.document.hidden = false;
  h.listeners.visibilitychange();
  assert.equal(h.state.pollInterval.delay, 5000);
  assert.equal(h.state.timerInterval.delay, 1000);
  assert.equal(h.effects.accountRefresh, 1);
});

test('connected status polling does not recreate the one-second timer', async () => {
  const h = createHarness({ connected: true, replies: [{ connected: true, verified: true, connected_seconds: 31 }] });
  h.controller.startLiveTimer();
  const timer = h.state.timerInterval;
  h.controller.startStatusPolling();
  const poll = h.state.pollInterval;
  await poll.callback();
  assert.equal(h.state.timerInterval, timer);
  assert.equal(h.state.connectedSeconds, 31);
  assert.equal(h.intervals.filter(item => item.delay === 1000).length, 1);
});

test('returning from a hidden window refreshes authoritative connection uptime', async () => {
  const h = createHarness({ connected: true, hidden: true, replies: [{ connected: true, verified: true, connected_seconds: 987 }] });
  h.state.pollInterval = { id: 90 };
  h.state.timerInterval = { id: 91 };
  h.listeners.visibilitychange();
  assert.equal(h.state.pollInterval, null);
  assert.equal(h.state.timerInterval, null);

  h.document.hidden = false;
  h.listeners.visibilitychange();
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(h.state.pollInterval.delay, 5000);
  assert.equal(h.state.timerInterval.delay, 1000);
  assert.equal(h.state.connectedSeconds, 987);
});

test('the live timer advances elapsed seconds and formats stable hh:mm:ss text', () => {
  const h = createHarness({ connected: true });
  h.controller.startLiveTimer();
  assert.equal(h.state.timerInterval.delay, 1000);
  h.state.timerInterval.callback();
  assert.equal(h.state.connectedSeconds, 1);
  assert.equal(h.timer.textContent, '00:00:01');
  assert.equal(h.controller.formatTime(3661), '01:01:01');
});
