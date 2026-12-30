import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';

const source = readFileSync(
  new URL('../ui/features/auto-reconnect.js', import.meta.url),
  'utf8'
);

function harness(overrides = {}) {
  const jobs = new Map();
  let nextId = 0;
  let enabled = true;
  let eligible = true;
  let connected = false;
  let busy = false;
  let network = true;
  let session = 1;
  let connectCalls = 0;

  const context = {
    window: {},
    setTimeout(callback, delay) {
      const id = ++nextId;
      jobs.set(id, { callback, delay });
      return id;
    },
    clearTimeout(id) {
      jobs.delete(id);
    }
  };
  runInNewContext(source, context);

  const controller = context.window.ByMeVPNAutoReconnect.create({
    isEnabled: () => enabled,
    isEligible: () => eligible,
    isConnected: () => connected,
    isBusy: () => busy,
    getSessionKey: () => session,
    hasNetwork: async () => network,
    connect: async () => {
      connectCalls += 1;
      if (overrides.connect) await overrides.connect();
    }
  });

  return {
    controller,
    jobs,
    async runNext() {
      const first = jobs.entries().next().value;
      assert.ok(first, 'expected a scheduled retry');
      const [id, job] = first;
      jobs.delete(id);
      await job.callback();
      return job.delay;
    },
    get connectCalls() { return connectCalls; },
    get connected() { return connected; },
    set enabled(value) { enabled = value; },
    set eligible(value) { eligible = value; },
    set connected(value) { connected = value; },
    set busy(value) { busy = value; },
    set network(value) { network = value; },
    set session(value) { session = value; }
  };
}

test('retries use Android backoff and cap at twenty seconds', async () => {
  const app = harness();
  assert.equal(app.controller.start(), true);
  assert.equal([...app.jobs.values()][0].delay, 1_500);
  await app.runNext();
  assert.equal([...app.jobs.values()][0].delay, 3_000);
  await app.runNext();
  assert.equal([...app.jobs.values()][0].delay, 6_000);
  await app.runNext();
  assert.equal([...app.jobs.values()][0].delay, 12_000);
  await app.runNext();
  assert.equal([...app.jobs.values()][0].delay, 20_000);
  await app.runNext();
  assert.equal([...app.jobs.values()][0].delay, 20_000);
});

test('missing public route waits without consuming a retry attempt', async () => {
  const app = harness();
  app.network = false;
  app.controller.start();
  await app.runNext();
  assert.equal(app.connectCalls, 0);
  assert.equal([...app.jobs.values()][0].delay, 1_500);
  app.network = true;
  await app.runNext();
  assert.equal(app.connectCalls, 1);
  assert.equal([...app.jobs.values()][0].delay, 3_000);
});

test('successful connection stops the retry loop', async () => {
  let app;
  app = harness({ connect: async () => { app.connected = true; } });
  app.controller.start();
  await app.runNext();
  assert.equal(app.connected, true);
  assert.equal(app.jobs.size, 0);
});

test('disabling the preference or changing account session cancels pending work', async () => {
  const disabled = harness();
  disabled.controller.start();
  disabled.enabled = false;
  await disabled.runNext();
  assert.equal(disabled.jobs.size, 0);
  assert.equal(disabled.connectCalls, 0);

  const changedSession = harness();
  changedSession.controller.start();
  changedSession.session = 2;
  await changedSession.runNext();
  assert.equal(changedSession.jobs.size, 0);
  assert.equal(changedSession.connectCalls, 0);
});

test('manual cancellation removes the pending timer', () => {
  const app = harness();
  app.controller.start();
  app.controller.cancel();
  assert.equal(app.jobs.size, 0);
});
