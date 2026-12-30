import test from 'node:test';
import assert from 'node:assert/strict';
import { createAppState } from '../ui/core/state.mjs';
import { I18N, TOAST_EN } from '../ui/core/localization.mjs';
import {
  VERIFIED_PLAN_TYPES,
  priceNoteForOffer,
  androidBestValuePlan,
  pricingCatalogPresentation
} from '../ui/features/pricing/model.mjs';
import {
  MOBILE_PROFILE,
  COUNTRY_PROFILES,
  isMobileNode,
  desktopServers,
  rankCandidates,
  mobileCandidates,
  profileSelection
} from '../ui/features/servers/model.mjs';
import { appVmModules, loadAppVmSource } from './app-vm-source.mjs';

test('app state factory returns isolated defaults and fresh collections', () => {
  const first = createAppState();
  const second = createAppState();
  assert.equal(first.settings.autoReconnect, true);
  assert.equal(first.settings.autoConnect, false);
  assert.notEqual(first.settings, second.settings);
  first.servers.push({ code: 'SE' });
  assert.deepEqual(second.servers, []);
});

test('localization module exports both locale catalogues', () => {
  assert.equal(typeof I18N, 'object');
  assert.equal(typeof I18N.ru, 'object');
  assert.equal(typeof I18N.en, 'object');
  assert.equal(typeof TOAST_EN, 'object');
  assert.ok(Object.keys(I18N.ru).length > 0);
  assert.ok(Object.keys(I18N.en).length > 0);
});

test('pricing module exports isolated product and presentation helpers', () => {
  assert.equal(typeof VERIFIED_PLAN_TYPES, 'object');
  assert.ok(Object.keys(VERIFIED_PLAN_TYPES).length > 0);
  assert.equal(typeof priceNoteForOffer, 'function');
  assert.equal(typeof androidBestValuePlan, 'function');
  assert.equal(typeof pricingCatalogPresentation, 'function');
});

test('server module exports profile data and pure selectors', () => {
  assert.equal(typeof MOBILE_PROFILE, 'string');
  assert.equal(typeof COUNTRY_PROFILES, 'object');
  assert.equal(typeof isMobileNode, 'function');
  assert.equal(typeof desktopServers, 'function');
  assert.equal(typeof rankCandidates, 'function');
  assert.equal(typeof mobileCandidates, 'function');
  assert.equal(typeof profileSelection, 'function');
});

test('VM adapter injects real modules and preserves the complete app body', () => {
  const source = loadAppVmSource();
  assert.equal(typeof appVmModules.state.createAppState, 'function');
  assert.ok(source.includes('const { createAppState } = __bymeModules.state;'));
  assert.ok(source.includes('const state = createAppState();'));
  assert.ok(source.includes('const autoReconnectApi'));
  assert.ok(!source.includes("import { createAppState }"));
});
