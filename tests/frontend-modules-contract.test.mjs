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

const translate = (ru, en) => en;

test('app state factory returns isolated defaults and fresh collections', () => {
  const first = createAppState();
  const second = createAppState();
  assert.equal(first.settings.autoReconnect, true);
  assert.equal(first.settings.autoConnect, false);
  assert.equal(first.settings.killSwitch, false);
  first.settings.favoriteServers.push('SE');
  assert.deepEqual(second.settings.favoriteServers, []);
  first.servers.push({ code: 'SE' });
  assert.deepEqual(second.servers, []);
});

test('localization exports both locale catalogues and toast translations', () => {
  assert.ok(I18N.ru && I18N.en);
  assert.equal(typeof I18N.ru.auto_reconnect_title, 'string');
  assert.equal(typeof I18N.en.auto_reconnect_title, 'string');
  assert.equal(TOAST_EN['VPN отключён'], 'VPN disconnected.');
});

test('pricing model uses fixed Android plan durations and verified best value', () => {
  assert.deepEqual(Object.keys(VERIFIED_PLAN_TYPES), ['month', 'quarter', 'half_year', 'year']);
  const offers = {
    month: { price: 119, days: 30 },
    quarter: { price: 329, days: 90 },
    half_year: { price: 594, days: 180 },
    year: { price: 1068, days: 360 }
  };
  assert.equal(androidBestValuePlan(offers), 'year');
  assert.equal(androidBestValuePlan({ ...offers, year: { price: 0, days: 360 } }), null);
  assert.equal(priceNoteForOffer('quarter', offers.quarter, translate), '109 RUB/month');
});

test('pricing presentation distinguishes loading, error and empty catalogue', () => {
  assert.equal(pricingCatalogPresentation({ pricingLoading: true, catalogReady: false }, {}, translate).retry, false);
  assert.equal(pricingCatalogPresentation({ pricingLoadError: 'API offline' }, {}, translate).retry, true);
  assert.equal(pricingCatalogPresentation({ catalogReady: false }, {}, translate).retry, true);
});

test('server profile model filters unsupported nodes and restores mobile profile', () => {
  assert.equal(MOBILE_PROFILE, 'mobile');
  assert.equal(COUNTRY_PROFILES.length, 4);
  const nodes = [
    { code: 'x1', network: 'xhttp', ping: 80, supported: true },
    { code: 'v1', network: 'tcp', ping: 50, supported: true },
    { code: 'bad', network: 'tcp', ping: 10, supported: false }
  ];
  assert.equal(isMobileNode(nodes[0]), true);
  assert.deepEqual(desktopServers(nodes).map(x => x.code), ['v1']);
  assert.deepEqual(mobileCandidates(nodes).map(x => x.code), ['x1']);
  assert.deepEqual(rankCandidates(nodes, () => 0).map(x => x.code), ['bad', 'v1', 'x1']);
  assert.equal(profileSelection(MOBILE_PROFILE).network, 'xhttp');
  assert.equal(profileSelection('SE'), null);
});
