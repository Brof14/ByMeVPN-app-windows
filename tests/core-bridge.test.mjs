import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';

const source = readFileSync(new URL('../ui/core/bridge.js', import.meta.url), 'utf8');

test('native bridge forwards command and arguments to the Tauri core', async () => {
  const calls = [];
  const context = createContext({
    window: {
      __TAURI__: {
        core: {
          invoke: async (command, args) => {
            calls.push([command, args]);
            return { ok: true };
          }
        }
      }
    }
  });
  runInContext(source, context);
  const result = await runInContext("window.ByMeVPNInvoke('vpn_start', {nodeCode:'se' })", context);
  assert.equal(result.ok, true);
  assert.equal(calls[0][0], 'vpn_start');
  assert.equal(calls[0][1].nodeCode, 'se');
});

test('native bridge refuses to simulate VPN or authentication outside Tauri', async () => {
  const context = createContext({ window: {} });
  runInContext(source, context);
  await assert.rejects(
    runInContext("window.ByMeVPNInvoke('vpn_start')", context),
    /ByMeVPN/
  );
});
