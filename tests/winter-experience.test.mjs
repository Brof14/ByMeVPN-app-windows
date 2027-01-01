import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';

const source = readFileSync(new URL('../ui/features/winter/winter.js', import.meta.url), 'utf8');

function createNode() {
  const classes = new Set();
  return {
    children: [],
    childElementCount: 0,
    textContent: '',
    classList: {
      add(name) { classes.add(name); },
      remove(name) { classes.delete(name); },
      toggle(name, force) {
        if (force === undefined ? !classes.has(name) : force) classes.add(name);
        else classes.delete(name);
      },
      contains(name) { return classes.has(name); }
    },
    style: { setProperty() {} },
    appendChild(child) {
      this.children.push(child);
      this.childElementCount = this.children.length;
    }
  };
}

function boot() {
  const nodes = new Map([
    'winter-snow', 'winter-countdown', 'winter-celebration',
    'winter-atmosphere', 'winter-celebration-note',
    'winter-days', 'winter-hours', 'winter-minutes'
  ].map(id => [id, createNode()]));
  const intervals = [];
  const listeners = [];
  const document = {
    hidden: false,
    documentElement: createNode(),
    getElementById: id => nodes.get(id) || null,
    createElement: () => createNode(),
    addEventListener: (name, callback) => listeners.push({ name, callback })
  };
  const window = {
    document,
    setInterval(callback, delay) {
      const timer = { callback, delay };
      intervals.push(timer);
      return timer;
    }
  };
  const context = createContext({ window, document, setInterval: window.setInterval });
  runInContext(source, context);
  return { api: window.ByMeVPNWinter, nodes, intervals, listeners, document };
}

test('New Year mode is active only on January 1 and has a six-hour greeting window', () => {
  const { api } = boot();
  const early = api.winterCalendar(new Date(2027, 0, 1, 5, 59));
  const later = api.winterCalendar(new Date(2027, 0, 1, 6, 0));
  const prior = api.winterCalendar(new Date(2026, 11, 31, 23, 59));
  assert.deepEqual({ ...early }, { isNewYearDay: true, celebrationWindow: true });
  assert.deepEqual({ ...later }, { isNewYearDay: true, celebrationWindow: false });
  assert.deepEqual({ ...prior }, { isNewYearDay: false, celebrationWindow: false });
});

test('winter init creates one lightweight snow layer and pauses it while hidden', () => {
  const { api, nodes, intervals, listeners, document } = boot();
  api.init((ru) => ru);
  assert.equal(nodes.get('winter-snow').childElementCount, 14);
  assert.equal(intervals.length, 1);
  assert.equal(intervals[0].delay, 60_000);
  assert.equal(listeners.length, 1);
  document.hidden = true;
  listeners[0].callback();
  assert.equal(document.documentElement.classList.contains('winter-paused'), true);
  api.init((ru) => ru);
  assert.equal(intervals.length, 1);
  assert.equal(listeners.length, 1);
  assert.equal(nodes.get('winter-snow').childElementCount, 14);
});

test('New Year card and countdown are mutually exclusive', () => {
  const { api, nodes } = boot();
  api.updateClock((ru, en) => ru, new Date(2027, 0, 1, 3));
  assert.equal(nodes.get('winter-countdown').classList.contains('hidden'), true);
  assert.equal(nodes.get('winter-celebration').classList.contains('hidden'), false);
  assert.equal(nodes.get('winter-celebration-note').textContent, 'Пусть этот год начнётся ярко.');
  api.updateClock((ru) => ru, new Date(2026, 11, 31, 23, 59));
  assert.equal(nodes.get('winter-countdown').classList.contains('hidden'), false);
  assert.equal(nodes.get('winter-celebration').classList.contains('hidden'), true);
  assert.match(nodes.get('winter-days').textContent, /^\d{2,}$/);
});
