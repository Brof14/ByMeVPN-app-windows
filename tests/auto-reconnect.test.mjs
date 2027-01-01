import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';

const source = readFileSync(new URL('../ui/features/vpn/auto-reconnect.js', import.meta.url), 'utf8');

function createController(options = {}) {
  const jobs = [];
  let nextId = 1;
  const window = {
    setTimeout(callback, delay) {
      const job = { id: nextId++, callback, delay, cancelled: false };
      jobs.push(job);
      return job.id;
    },
    clearTimeout(id) {
      const job = jobs.find(item => item.id === id);
      if (job) job.cancelled = true;
    }
  };
  const context = createContext({ window });
  runInContext(source, context);
  const Controller = window.ByMeVpnAutoReconnect;
  const calls = { check: 0, reconnect: 0, retry: 0, stopped: [] };
  const controller = new Controller({
    isEnabled: () => options.enabled !== false,
    isConnected: () => options.connected === true,
    isBusy: () => options.busy === true,
    isEligible: () => options.eligible !== false,
    checkStatus: async () => { calls.check += 1; },
    reconnect: async () => { calls.reconnect += 1; },
    onRetry: () => { calls.retry += 1; },
    onStopped: reason => calls.stopped.push(reason),
    schedule: window.setTimeout,
    cancelSchedule: window.clearTimeout
  });
  return { controller, jobs, calls };
}

test('reconnect begins after the first short backoff and grows after failures', async () => {
  const { controller, jobs, calls } = createController();
  assert.equal(controller.start(), true);
  assert.equal(jobs[0].delay, 1500);
  await jobs[0].callback();
  assert.equal(calls.check, 1);
  assert.equal(calls.reconnect, 1);
  assert.equal(jobs[1].delay, 3000);
  await jobs[1].callback();
  assert.equal(jobs[2].delay, 6000);
  controller.cancel('test');
});

test('retry delays match Android and remain capped at 20 seconds', async () => {
  const { controller, jobs } = createController();
  controller.start();
  for (const delay of [1500, 3000, 6000, 12000, 20000, 20000, 20000]) {
    const next = jobs[jobs.length - 1];
    assert.equal(next.delay, delay);
    await next.callback();
  }
  controller.cancel('test');
});

test('a successful connection stops the retry loop', async () => {
  let connected = false;
  const jobs = [];
  let nextId = 1;
  const window = {
    setTimeout(callback, delay) { const j={id:nextId++,callback,delay}; jobs.push(j); return j.id; },
    clearTimeout(id) { const j=jobs.find(x=>x.id===id); if(j) j.cancelled=true; }
  };
  const context=createContext({window});
  runInContext(source,context);
  const c = new window.ByMeVpnAutoReconnect({
    isEnabled:()=>true,isConnected:()=>connected,isBusy:()=>false,isEligible:()=>true,
    checkStatus:async()=>{},reconnect:async()=>{connected=true;},
    schedule:window.setTimeout,cancelSchedule:window.clearTimeout
  });
  c.start();
  await jobs[0].callback();
  assert.equal(c.active,false);
  assert.equal(jobs.length,1);
});

test('disabled, ineligible and cancelled reconnects never invoke the VPN', async () => {
  const disabled=createController({enabled:false});
  assert.equal(disabled.controller.start(),false);
  const ineligible=createController({eligible:false});
  assert.equal(ineligible.controller.start(),false);
  const cancelled=createController();
  cancelled.controller.start();
  cancelled.controller.cancel('manual');
  await cancelled.jobs[0].callback();
  assert.equal(cancelled.calls.check,0);
  assert.equal(cancelled.calls.reconnect,0);
});

test('busy connection operations are deferred without consuming a retry attempt', async () => {
  const {controller,jobs,calls}=createController({busy:true});
  controller.start();
  await jobs[0].callback();
  assert.equal(calls.check,0);
  assert.equal(calls.reconnect,0);
  assert.equal(jobs[1].delay,1000);
  controller.cancel('test');
});

test('the native watchdog signals a hidden window after a disconnected status', () => {
  const main = readFileSync(new URL('../src-tauri/src/main.rs', import.meta.url), 'utf8');
  const app = readFileSync(new URL('../ui/app.js', import.meta.url), 'utf8');
  assert.match(main, /bounded auto-reconnect preference/);
  const netWatch = readFileSync(new URL('../src-tauri/src/net_watch.rs', import.meta.url), 'utf8');
  assert.ok(main.includes('should_emit_disconnect('));
  assert.ok(main.includes('previously_connected,'));
  assert.ok(main.includes('if let Ok(metrics) = service::vpn_status'));
  assert.ok(!main.includes('unwrap_or(false);\n                    tray::set_connected(&watchdog, connected);\n                    if !connected'));
  assert.match(netWatch, /previously_connected: bool, connected: bool/);
  assert.ok(netWatch.includes('previously_connected && !connected'));
  assert.match(app, /listen\('vpn-watchdog-disconnected'/);
  assert.match(app, /if \(document\.hidden && state\.vpnConnected && !state\.connectionBusy\)/);
  assert.match(app, /void checkVpnStatus\(\)/);
});

test('the Windows preference defaults to Android autoReconnect=true', () => {
  const state = readFileSync(new URL('../ui/core/state.js', import.meta.url), 'utf8');
  const native = readFileSync(new URL('../src-tauri/src/settings.rs', import.meta.url), 'utf8');
  assert.match(state, /autoReconnect: true/);
  assert.match(native, /"autoReconnect": true/);
});
