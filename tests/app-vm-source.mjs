import { readFileSync } from 'node:fs';
import * as state from '../ui/core/state.mjs';
import * as localization from '../ui/core/localization.mjs';
import * as pricing from '../ui/features/pricing/model.mjs';
import * as servers from '../ui/features/servers/model.mjs';

export const appVmModules = Object.freeze({ state, localization, pricing, servers });

export function loadAppVmSource() {
  const source = readFileSync(new URL('../ui/app.js', import.meta.url), 'utf8');
  const importStart = source.indexOf("import { createAppState }");
  const bodyStart = source.indexOf('// Safe Tauri IPC Bridge', importStart);
  if (importStart < 0 || bodyStart < 0) {
    throw new Error('Unable to locate the app module import section.');
  }
  const prelude = [
    'const { createAppState } = __bymeModules.state;',
    'const { I18N, TOAST_EN } = __bymeModules.localization;',
    'const { VERIFIED_PLAN_TYPES, priceNoteForOffer, androidBestValuePlan, pricingCatalogPresentation } = __bymeModules.pricing;',
    'const { MOBILE_PROFILE, COUNTRY_PROFILES, isMobileNode, desktopServers, profileSelection } = __bymeModules.servers;',
    'const rankServerCandidates = __bymeModules.servers.rankCandidates;',
    'const selectMobileCandidates = __bymeModules.servers.mobileCandidates;',
    'function rankCandidates(list) { return rankServerCandidates(list, automaticServerProtocolRank); }',
    'function mobileCandidates(list) { return selectMobileCandidates(list, automaticServerProtocolRank); }'
  ].join(String.fromCharCode(10));
  return source.slice(0, importStart) + prelude + String.fromCharCode(10) + source.slice(bodyStart);
}
