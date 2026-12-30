/** Canonical desktop server profiles and pure catalog selectors. */
export const MOBILE_PROFILE = 'mobile';
export const COUNTRY_PROFILES = [
  { code: 'DE', name: 'Германия', name_en: 'Germany' },
  { code: 'PL', name: 'Польша', name_en: 'Poland' },
  { code: 'ES', name: 'Испания', name_en: 'Spain' },
  { code: 'SE', name: 'Швеция', name_en: 'Sweden' }
];

export function isMobileNode(server) {
  return String(server?.network || '').toLowerCase() === 'xhttp';
}

// The regular nodes, unless the subscription only offers mobile ones.
export function desktopServers(servers) {
  const supported = Array.isArray(servers) ? servers.filter(s => s && s.supported !== false) : [];
  const main = supported.filter(server => !isMobileNode(server));
  return main.length ? main : supported;
}

export function rankCandidates(list, protocolRank = () => 0) {
  const latency = server => Number(server.ping) > 0
    ? Number(server.ping) : Number.POSITIVE_INFINITY;
  return [...(Array.isArray(list) ? list : [])].sort((a, b) =>
    latency(a) - latency(b) || protocolRank(a) - protocolRank(b));
}

export function mobileCandidates(servers, protocolRank = () => 0) {
  return rankCandidates((Array.isArray(servers) ? servers : [])
    .filter(server => server && server.supported !== false && isMobileNode(server)), protocolRank);
}

// The saved choice may name a profile instead of a catalog node, so restoring
// it must not depend on the catalog still containing that code.
export function profileSelection(code) {
  if (code !== MOBILE_PROFILE) return null;
  return {
    code: MOBILE_PROFILE, name: 'Авто · Мобильный интернет',
    name_en: 'Auto · Mobile data', country: '', country_en: '',
    flag: '📶', ping: 0, protocol: 'vless', security: '', network: 'xhttp'
  };
}

