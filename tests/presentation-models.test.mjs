import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';

const accessSource = readFileSync(new URL('../ui/features/access/presentation.js', import.meta.url), 'utf8');
const billingSource = readFileSync(new URL('../ui/features/billing/presentation.js', import.meta.url), 'utf8');
const latencySource = readFileSync(new URL('../ui/features/servers/latency-presentation.js', import.meta.url), 'utf8');
const serverPresentationSource = readFileSync(new URL('../ui/features/servers/presentation.js', import.meta.url), 'utf8');
const serverSelectionSource = readFileSync(new URL('../ui/features/servers/selection.js', import.meta.url), 'utf8');
const translate = (ru, en) => ru;
const expired = subscription => subscription?.status === 'expired';

function boot() {
  const context = createContext({ window: {} });
  runInContext(accessSource, context);
  runInContext(billingSource, context);
  runInContext(latencySource, context);
  runInContext(serverPresentationSource, context);
  runInContext(serverSelectionSource, context);
  return context.window;
}

test('server latency model keeps median, range, loss and probe source in one result', () => {
  const api = boot();
  const result = api.ByMeVPNServerLatencyPresentation({
    ping: 47,
    rtt_min_ms: 39,
    rtt_max_ms: 72,
    rtt_loss_percent: 5,
    ping_method: 'vpn_https'
  }, translate);
  assert.equal(result.latency, 47);
  assert.equal(result.tone, 'measured');
  assert.equal(result.label, '47 ms');
  assert.match(result.title, /через VPN/);
  assert.match(result.title, /от 39 до 72/);
  assert.match(result.title, /не ответило 5%/);
  assert.equal(result.aria, result.title);
});

test('server latency model preserves queued, checking, failed and unknown states', () => {
  const present = boot().ByMeVPNServerLatencyPresentation;
  assert.equal(present({ ping: -2 }, translate).tone, 'failed');
  assert.equal(present({ ping: -3 }, translate).tone, 'checking');
  assert.equal(present({ ping: -4 }, translate).tone, 'queued');
  assert.equal(present({ ping: 0 }, translate).tone, 'unknown');
  assert.equal(present({ ping: 420 }, translate).tone, 'slow');
});

test('home access presentation keeps trial eligibility and unavailable reasons distinct', () => {
  const present = boot().ByMeVPNAccessPresentation.homeNoPlan;
  assert.equal(present({ status: 'none', trial_available: true }, false, false, translate).action, 'trial');
  assert.equal(present({ status: 'none', trial_available: false, trial_unavailable_reason: 'trial_already_used' }, false, false, translate).action, 'plans');
  assert.equal(present({ status: 'none', trial_unavailable_reason: 'trial_activation_pending' }, false, false, translate).action, 'refresh');
  assert.equal(present({ status: 'unknown' }, false, true, translate).disabled, true);
});

test('trial presentation only enables payment for a signed-in, eligible and available offer', () => {
  const present = boot().ByMeVPNAccessPresentation.trialPage;
  const offer = { checkout_enabled: true, available: true };
  const eligible = present({ status: 'none', trial_available: true }, false, false, true, offer, expired, translate);
  assert.equal(eligible.canPay, true);
  assert.equal(eligible.showCheckout, true);
  assert.equal(eligible.showCheck, true);
  const unsigned = present({ status: 'none', trial_available: true }, false, false, false, offer, expired, translate);
  assert.equal(unsigned.canPay, false);
  const unavailable = present({ status: 'none', trial_available: true }, false, false, true, { checkout_enabled: false, available: true }, expired, translate);
  assert.equal(unavailable.canPay, false);
  const expiredAccess = present({ status: 'expired', trial_available: true }, false, false, true, offer, expired, translate);
  assert.equal(expiredAccess.offerTrial, false);
});


test('billing presentation keeps unknown renewal distinct from disabled renewal', () => {
  const present = boot().ByMeVPNBillingPresentation;
  assert.equal(present.renewalStatus(true, translate).badgeClass, 'badge-auto-renew');
  assert.equal(present.renewalStatus(false, translate).short, 'Отключено');
  assert.equal(present.renewalStatus(null, translate).short, 'Информация недоступна');
  assert.equal(present.renewalPage(false, false, null, false, translate).showCancel, false);
  assert.equal(present.renewalPage(true, false, false, true, translate).showEnable, true);
});

test('billing presentation requires a complete server-confirmed plan set for best value', () => {
  const present = boot().ByMeVPNBillingPresentation;
  const types = {
    month: { days: 30 }, quarter: { days: 90 },
    half_year: { days: 180 }, year: { days: 360 }
  };
  const full = {
    month: { price: 300, days: 30 }, quarter: { price: 800, days: 90 },
    half_year: { price: 1600, days: 180 }, year: { price: 2700, days: 360 }
  };
  assert.equal(present.androidBestValuePlan(full, types), 'year');
  assert.equal(present.androidBestValuePlan({ month: full.month }, types), null);
  assert.equal(present.priceNoteForOffer('year', { price: 991, days: 450 }, translate), '67 ₽ / месяц');
  assert.equal(present.pricingCatalog({ pricingLoading: true, catalogReady: false }, {}, translate).retry, false);
});


test('server labels expose protocol/transport clearly without leaking hostnames or endpoints', () => {
  const present = boot().ByMeVPNServerPresentation;
  assert.equal(present.protocolLabel({ protocol: 'vless', security: 'reality' }), 'VLESS Reality');
  assert.equal(present.protocolLabel({ protocol: 'hysteria2', security: 'tls' }), 'Hysteria 2');
  assert.equal(present.transportLabel({ network: 'grpc' }), 'gRPC');
  assert.equal(present.transportLabel({ network: 'tcp' }), 'TCP');
  assert.equal(present.friendlyLabel('Germany'), 'Germany');
  assert.equal(present.friendlyLabel('de.example.com'), '');
  assert.equal(present.friendlyLabel('192.0.2.1:443'), '');
});


test('server selection keeps auto, mobile, desktop and country profiles distinct', () => {
  const select = boot().ByMeVPNServerSelection.create({ mobileProfile: 'mobile' });
  const servers = [
    { country_code: 'DE', name: 'de-fast', network: 'tcp', ping: 45 },
    { country_code: 'DE', name: 'de-reality', network: 'tcp', protocol: 'vless', security: 'reality', ping: 45 },
    { country_code: 'SE', name: 'se-mobile', network: 'xhttp', ping: 20 },
    { country_code: 'PL', name: 'pl-unsupported', network: 'tcp', ping: 10, supported: false }
  ];
  assert.deepEqual(JSON.parse(JSON.stringify(select.desktopServers(servers).map(s => s.name))), ['de-fast', 'de-reality']);
  assert.equal(select.rankCandidates(servers).find(s => s.country_code === 'DE').name, 'de-reality');
  assert.deepEqual(JSON.parse(JSON.stringify(select.mobileCandidates(servers).map(s => s.name))), ['se-mobile']);
  assert.equal(select.profileSelection('mobile').network, 'xhttp');
  assert.equal(select.profileSelection('auto'), null);
  assert.equal(select.countryProfileServer(
    { code: 'DE', name: 'Германия', name_en: 'Germany' }, servers
  ).name, 'Германия');
  assert.equal(select.countryProfileServer(
    { code: 'FR', name: 'Франция', name_en: 'France' }, servers
  ), null);
});


test('subscription clock preserves unknown and expired states without mutating server data', () => {
  const present = boot().ByMeVPNAccessPresentation;
  const sub = { seconds_remaining: 120, _receivedAt: 1000 };
  assert.equal(present.subscriptionRemaining(sub, 1000), 120);
  assert.equal(present.subscriptionRemaining(sub, 31000), 90);
  assert.equal(present.subscriptionRemaining(sub, 121000), 0);
  assert.equal(present.subscriptionRemaining({ seconds_remaining: 0 }, 1000), 0);
  assert.equal(present.subscriptionExpired({ seconds_remaining: 0 }, 1000), true);
  assert.equal(present.subscriptionExpired(sub, 121000), true);
  assert.equal(sub.seconds_remaining, 120);
});

test('billing plan types are immutable, exact Android V2 SKU metadata', () => {
  const types = boot().ByMeVPNBillingPresentation.planTypes;
  assert.deepEqual(JSON.parse(JSON.stringify(types)), {
    month: { sku: '1m', days: 30, months: 1 },
    quarter: { sku: '3m', days: 90, months: 3 },
    half_year: { sku: '6m', days: 180, months: 6 },
    year: { sku: '12m', days: 360, months: 12 }
  });
  assert.equal(Object.isFrozen(types), true);
});


test('server display and automatic labels follow language without exposing host details', () => {
  const present = boot().ByMeVPNServerPresentation;
  const text = (ru, en) => en;
  assert.equal(present.displayName({ code: 'auto' }, 'en', text), 'Automatic');
  assert.equal(present.displayName({
    code: 'de-1', profile: 'country', name: 'Германия', name_en: 'Germany'
  }, 'en', text), 'Germany');
  assert.equal(present.displayName({
    code: 'de-1', name: 'Берлин', name_en: 'Berlin', country_en: 'Germany'
  }, 'en', text), 'Berlin');
  assert.equal(present.displayName({
    code: 'de-1', name: 'de.example.net', country: 'Германия'
  }, 'ru', text), 'Германия');
  assert.equal(present.automaticSubtitle(
    { code: 'auto' }, true, { country: 'de.example.net' }, null, text
  ), 'We will choose a server');
  assert.equal(present.modeHint('mobile', 'mobile', text), 'For phone tethering');
  assert.equal(present.modeHint('auto', 'mobile', text), 'Fastest right now');
  assert.equal(present.automaticSubtitle(
    { code: 'auto' }, false, null, { name: 'de.example.net', ping: 21 }, text
  ), 'We will choose a server');
  assert.equal(present.automaticSubtitle(
    { code: 'auto' }, true, { country: 'Germany' }, { rtt_ms: 18 }, text
  ), 'Selected server: Germany · 18 ms');
});
