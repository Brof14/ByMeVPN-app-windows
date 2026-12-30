import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';

const source = readFileSync(
  new URL('../ui/features/account/snapshot-controller.js', import.meta.url),
  'utf8'
);

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((ok, fail) => {
    resolve = ok;
    reject = fail;
  });
  return { promise, resolve, reject };
}

function createHarness(options = {}) {
  const calls = [];
  const toasts = [];
  const updates = { devices: 0, vpn: 0, user: 0, subscription: 0 };
  const state = {
    user: { id: 'account-a' },
    subscription: { status: 'active', max_devices: 2 },
    sessionEpoch: 7,
    devicesRefreshGeneration: 0,
    devicesRefreshing: false,
    devices: [],
    devicesSupported: false,
    devicesUnavailable: false,
    devicesLoaded: false,
    subscriptionRefreshCount: 0
  };

  const invoke = async command => {
    calls.push(command);
    if (command !== 'account_snapshot') throw new Error('unexpected command: ' + command);
    if (options.deferred) return options.deferred.promise;
    if (options.reject) throw options.reject;
    return options.response === undefined ? null : options.response;
  };

  const context = createContext({ window: {} });
  runInContext(source, context);
  const controller = context.window.ByMeVPNAccountSnapshotController.create({
    state,
    invoke,
    updateDevicesUi: () => { updates.devices += 1; },
    updateVpnUi: () => { updates.vpn += 1; },
    updateUserUi: () => { updates.user += 1; },
    updateSubscriptionUi: () => { updates.subscription += 1; },
    setSubscription: value => { state.subscription = value; },
    subscriptionExpired: value => value?.status === 'expired',
    showToast: (...args) => toasts.push(args)
  });

  return { controller, state, calls, toasts, updates };
}

test('overlapping refreshes share one account request and promote notification intent', async () => {
  const gate = deferred();
  const h = createHarness({ deferred: gate });
  const first = h.controller.refresh(false);
  const second = h.controller.refresh(true);

  assert.deepEqual(h.calls, ['account_snapshot']);
  assert.equal(h.state.subscriptionRefreshCount, 1);
  assert.equal(h.state.devicesRefreshing, true);

  const devices = [{ id: 'device-1', is_current: true }];
  gate.resolve({
    user: { id: 'account-a', email: 'user@example.test' },
    subscription: { status: 'active', max_devices: 5 },
    devices_supported: true,
    devices
  });
  await Promise.all([first, second]);

  assert.equal(h.state.user.email, 'user@example.test');
  assert.equal(h.state.subscription.max_devices, 5);
  assert.deepEqual(h.state.devices, devices);
  assert.equal(h.state.devicesSupported, true);
  assert.equal(h.state.devicesUnavailable, false);
  assert.equal(h.state.devicesLoaded, true);
  assert.equal(h.state.devicesRefreshing, false);
  assert.equal(h.state.subscriptionRefreshCount, 0);
  assert.equal(h.toasts.length, 1);
  assert.equal(h.toasts[0][0], 'Данные аккаунта обновлены');
});

test('a response from an earlier account session cannot overwrite the new session', async () => {
  const gate = deferred();
  const h = createHarness({ deferred: gate });
  const pending = h.controller.refresh(true);
  h.state.sessionEpoch += 1;
  h.state.devicesRefreshGeneration += 1;
  h.state.user = { id: 'account-b' };
  h.state.subscription = { status: 'trial', max_devices: 2 };
  h.state.devices = [{ id: 'new-session-device' }];
  h.state.devicesRefreshing = false;

  gate.resolve({
    user: { id: 'account-a', email: 'stale@example.test' },
    subscription: { status: 'active', max_devices: 10 },
    devices_supported: true,
    devices: [{ id: 'stale-device' }]
  });
  await pending;

  assert.deepEqual(h.state.user, { id: 'account-b' });
  assert.deepEqual(h.state.subscription, { status: 'trial', max_devices: 2 });
  assert.deepEqual(h.state.devices, [{ id: 'new-session-device' }]);
  assert.equal(h.toasts.length, 0);
  assert.equal(h.state.subscriptionRefreshCount, 0);
});

test('a newer device generation wins over an older account snapshot', async () => {
  const gate = deferred();
  const h = createHarness({ deferred: gate });
  const pending = h.controller.refresh(false);
  h.state.devicesRefreshGeneration += 1;
  h.state.devices = [{ id: 'newer-device-result' }];
  h.state.devicesSupported = true;
  h.state.devicesLoaded = true;

  gate.resolve({
    user: { id: 'account-a', email: 'fresh@example.test' },
    subscription: { status: 'active', max_devices: 5 },
    devices_supported: true,
    devices: [{ id: 'older-device-result' }]
  });
  await pending;

  assert.equal(h.state.user.email, 'fresh@example.test');
  assert.equal(h.state.subscription.max_devices, 5);
  assert.deepEqual(h.state.devices, [{ id: 'newer-device-result' }]);
  assert.equal(h.state.devicesRefreshing, true);
  assert.equal(h.state.subscriptionRefreshCount, 0);
});

test('a failed refresh reports unavailable devices and clears its loading state', async () => {
  const h = createHarness({ reject: new Error('backend unavailable') });
  await h.controller.refresh(true);

  assert.equal(h.state.devices.length, 0);
  assert.equal(h.state.devicesSupported, false);
  assert.equal(h.state.devicesUnavailable, true);
  assert.equal(h.state.devicesLoaded, true);
  assert.equal(h.state.devicesRefreshing, false);
  assert.equal(h.state.subscriptionRefreshCount, 0);
  assert.equal(h.toasts.length, 1);
  assert.match(h.toasts[0][0], /Не удалось обновить аккаунт/);
  assert.equal(h.toasts[0][1], true);
});

test('an empty account response is treated as an unavailable device snapshot', async () => {
  const h = createHarness({ response: null });
  await h.controller.refresh(false);
  assert.equal(h.state.devicesUnavailable, true);
  assert.equal(h.state.devicesLoaded, true);
  assert.equal(h.state.devicesRefreshing, false);
  assert.equal(h.toasts.length, 0);
});

test('a caller without a signed-in user does not issue a request', async () => {
  const h = createHarness();
  h.state.user = null;
  await h.controller.refresh(true);
  assert.deepEqual(h.calls, []);
  assert.equal(h.state.subscriptionRefreshCount, 0);
});
