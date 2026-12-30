import { readFileSync } from 'node:fs';

const uiRoot = new URL('../../ui/', import.meta.url);
const readUiFile = path => readFileSync(new URL(path, uiRoot), 'utf8');

/**
 * Boot the same ordered classic-script core used by the Tauri WebView.
 * Keep this in one place so contract tests do not silently test an incomplete
 * app.js-only environment.
 */
export function bootFrontend(context, runInContext) {
  runInContext(
    "if (typeof window === 'undefined') globalThis.window = globalThis; " +
      "if (!window.setTimeout) window.setTimeout = setTimeout; " +
      "if (!window.clearTimeout) window.clearTimeout = clearTimeout;",
    context
  );
  runInContext(readUiFile('core/state.js'), context);
  runInContext(readUiFile('core/i18n.js'), context);
  runInContext(readUiFile('core/bridge.js'), context);
  runInContext(readUiFile('features/servers/latency-presentation.js'), context);
  runInContext(readUiFile('features/access/presentation.js'), context);
  runInContext(readUiFile('features/protection/controller.js'), context);
  runInContext(readUiFile('features/settings/controller.js'), context);
  runInContext(readUiFile('features/vpn/health-controller.js'), context);
  runInContext(readUiFile('features/vpn/auto-reconnect.js'), context);
  runInContext(readUiFile('features/winter/winter.js'), context);
  runInContext(readUiFile('app.js'), context);
}
