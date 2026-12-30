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
import {
  subscriptionRemaining,
  subscriptionExpired,
  homeNoPlanPresentation,
  trialPagePresentation,
  renewalStatusPresentation,
  renewalPagePresentation
} from '../ui/features/subscriptions/presentation.mjs';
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

test('subscription expiry uses a deterministic clock and treats zero as expired', () => {
  const now = 1_000_000;
  const active = { seconds_remaining: 120, _receivedAt: now - 5_000 };
  assert.equal(subscriptionRemaining(active, now), 115);
  assert.equal(subscriptionExpired(active, now), false);
  assert.equal(subscriptionRemaining({ seconds_remaining: 0 }, now), 0);
  assert.equal(subscriptionExpired({ seconds_remaining: 0 }, now), true);
  assert.equal(subscriptionRemaining({ seconds_remaining: null }, now), null);
});

test('subscription presentation module exposes independent view-model selectors', () => {
  const english = (ru, en) => en;
  assert.equal(typeof homeNoPlanPresentation, 'function');
  assert.equal(typeof trialPagePresentation, 'function');
  assert.equal(typeof renewalStatusPresentation, 'function');
  assert.equal(typeof renewalPagePresentation, 'function');
  const inactive = homeNoPlanPresentation({ status: 'none', trial_available: true }, false, false, english);
  assert.equal(inactive.action, 'trial');
  assert.equal(inactive.disabled, false);
  const renewal = renewalStatusPresentation(null, english);
  assert.equal(typeof renewal.label, 'string');
  assert.equal(renewal.badgeClass, 'renewal-status-neutral');
  const page = renewalPagePresentation(true, false, false, true, english);
  assert.equal(page.showEnable, true);
  assert.equal(page.showCancel, false);
});

test('VM adapter injects real modules and preserves the complete app body', () => {
  const source = loadAppVmSource();
  assert.equal(typeof appVmModules.state.createAppState, 'function');
  assert.equal(typeof appVmModules.subscriptions.subscriptionExpired, 'function');
  assert.ok(source.includes('const { createAppState } = __bymeModules.state;'));
  assert.ok(source.includes('const { subscriptionRemaining: subscriptionRemainingModel'));
  assert.ok(source.includes('const state = createAppState();'));
  assert.ok(source.includes('const autoReconnectApi'));
  assert.ok(!source.includes("import { createAppState }"));
});
