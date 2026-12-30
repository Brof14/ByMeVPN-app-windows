import { readFileSync } from 'node:fs';
import * as state from '../ui/core/state.mjs';
import * as localization from '../ui/core/localization.mjs';
import * as pricing from '../ui/features/pricing/model.mjs';
import * as servers from '../ui/features/servers/model.mjs';
import * as subscriptions from '../ui/features/subscriptions/presentation.mjs';

export const appVmModules = Object.freeze({ state, localization, pricing, servers, subscriptions });

export function loadAppVmSource() {
  const source = readFileSync(new URL('../ui/app.js', import.meta.url), 'utf8');
  const importPattern = /^import[\s\S]*?\sfrom\s+['"][^'"]+['"];\s*/gm;
  const withoutImports = source.replace(importPattern, '');
  const bannerEnd = withoutImports.indexOf('*/');
  if (bannerEnd < 0 || !withoutImports.includes('const state = createAppState();')) {
    throw new Error('Unable to locate the frontend banner or state initializer.');
  }

  const prelude = [
    'const { createAppState } = __bymeModules.state;',
    'const { I18N, TOAST_EN } = __bymeModules.localization;',
    'const { VERIFIED_PLAN_TYPES, priceNoteForOffer: priceNoteForOfferModel, androidBestValuePlan, pricingCatalogPresentation: pricingCatalogPresentationModel } = __bymeModules.pricing;',
    'function priceNoteForOffer(code, offer, translate = uiText) { return priceNoteForOfferModel(code, offer, translate); }',
    'function pricingCatalogPresentation(appState, offers, translate = uiText) { return pricingCatalogPresentationModel(appState, offers, translate); }',
    'const { MOBILE_PROFILE, COUNTRY_PROFILES, isMobileNode, desktopServers, profileSelection, rankCandidates: rankServerCandidates, mobileCandidates: selectMobileCandidates } = __bymeModules.servers;'
    'const { subscriptionRemaining, subscriptionExpired, homeNoPlanPresentation: homeNoPlanPresentationModel, trialPagePresentation: trialPagePresentationModel, renewalStatusPresentation: renewalStatusPresentationModel, renewalPagePresentation: renewalPagePresentationModel } = __bymeModules.subscriptions;',
    'const homeNoPlanPresentation = (sub, trialBusy = false, subscriptionBusy = false) => homeNoPlanPresentationModel(sub, trialBusy, subscriptionBusy, uiText);',
    'const trialPagePresentation = (sub, checking = false, activating = false, signedIn = true, offer = null) => trialPagePresentationModel(sub, checking, activating, signedIn, offer, uiText);',
    'const renewalStatusPresentation = value => renewalStatusPresentationModel(value, uiText);',
    'const renewalPagePresentation = (checked, refreshing, enabled, canEnable) => renewalPagePresentationModel(checked, refreshing, enabled, canEnable, uiText);'
  ].join(String.fromCharCode(10));

  return withoutImports.slice(0, bannerEnd + 2) +
    String.fromCharCode(10) + prelude + String.fromCharCode(10) +
    withoutImports.slice(bannerEnd + 2);
}
