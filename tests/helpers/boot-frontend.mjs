import { readFileSync } from 'node:fs';

const uiRoot = new URL('../../ui/', import.meta.url);
const readUiFile = path => readFileSync(new URL(path, uiRoot), 'utf8');

/**
 * Boot the same ordered classic-script core used by the Tauri WebView.
 * Keep this in one place so contract tests do not silently test an incomplete
 * app.js-only environment.
 */
export function bootFrontend(context, runInContext) {
  // Browser timers are injected explicitly; vm contexts do not provide them
  // consistently unless a harness opts in.
  for (const name of ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval']) {
    if (typeof context[name] !== 'function') context[name] = globalThis[name];
  }
  runInContext(
    "if (typeof window === 'undefined') globalThis.window = globalThis; " +
      "for (const name of ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval']) " +
      "if (!window[name]) window[name] = globalThis[name];",
    context
  );
  runInContext(readUiFile('core/state.js'), context);
  runInContext(readUiFile('core/i18n.js'), context);
  runInContext(readUiFile('core/bridge.js'), context);
  runInContext(readUiFile('features/servers/latency-presentation.js'), context);
  runInContext(readUiFile('features/servers/presentation.js'), context);
  runInContext(readUiFile('features/servers/selection.js'), context);
  runInContext(readUiFile('features/servers/list-controller.js'), context);
  runInContext(readUiFile('features/access/presentation.js'), context);
  runInContext(readUiFile('features/billing/presentation.js'), context);
  runInContext(readUiFile('features/protection/controller.js'), context);
  runInContext(readUiFile('features/settings/controller.js'), context);
  runInContext(readUiFile('features/split-tunnel/controller.js'), context);
  runInContext(readUiFile('features/catalog/controller.js'), context);
  runInContext(readUiFile('features/account/snapshot-controller.js'), context);
  runInContext(readUiFile('features/vpn/health-controller.js'), context);
  runInContext(readUiFile('features/vpn/auto-reconnect.js'), context);
  runInContext(readUiFile('features/update/controller.js'), context);
  runInContext(readUiFile('features/winter/winter.js'), context);
  runInContext(readUiFile('app.js'), context);
}
