import test from 'node:test';
import { bootFrontend } from './helpers/boot-frontend.mjs';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';

const js = readFileSync(new URL('../ui/app.js', import.meta.url), 'utf8');
const i18n = readFileSync(new URL('../ui/core/i18n.js', import.meta.url), 'utf8');
const html = readFileSync(new URL('../ui/index.html', import.meta.url), 'utf8');
const rust = readFileSync(new URL('../src-tauri/src/settings.rs', import.meta.url), 'utf8');

function localeHarness(language) {
  const document = {
    documentElement: { lang: 'ru' },
    addEventListener() {},
    getElementById(id) { return id === 'page-title' ? { textContent: '' } : null; },
    querySelector() { return null; },
    querySelectorAll() { return []; }
  };
  const sandbox = createContext({
    console, document, navigator: { language },
    window: {}, setTimeout, clearTimeout, setInterval, clearInterval
  });
  bootFrontend(sandbox, runInContext);
  return { eval: expression => runInContext(expression, sandbox), document };
}

test('Android parity: system mode is the persisted default and a selectable UI option', () => {
  assert.match(rust, /"language": "system"/);
  assert.ok(rust.includes('Some("ru" | "en" | "system")'));
  assert.match(html, /data-lang="system"/);
  assert.match(i18n, /system_language: 'Системный'/);
  assert.match(i18n, /system_language: 'System'/);
});

test('system language resolves English locale and English regional variants', () => {
  for (const locale of ['en', 'en-US', 'EN-gb']) {
    const app = localeHarness(locale);
    assert.equal(app.eval('effectiveLanguage()'), 'en');
    assert.equal(app.eval("uiText('Привет', 'Hello')"), 'Hello');
    app.eval("applyLanguage('system')");
    assert.equal(app.document.documentElement.lang, 'en');
  }
});

test('system language resolves unsupported locales to Russian', () => {
  for (const locale of ['ru-RU', 'de-DE', '']) {
    const app = localeHarness(locale);
    assert.equal(app.eval('effectiveLanguage()'), 'ru');
    app.eval("applyLanguage('system')");
    assert.equal(app.document.documentElement.lang, 'ru');
  }
});

test('explicit choice overrides the system locale', () => {
  const app = localeHarness('en-US');
  app.eval("state.settings.language = 'ru'");
  assert.equal(app.eval('effectiveLanguage()'), 'ru');
  app.eval("state.settings.language = 'en'");
  assert.equal(app.eval('effectiveLanguage()'), 'en');
});
