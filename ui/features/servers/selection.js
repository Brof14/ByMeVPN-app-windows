/* Server catalog selection policy. No DOM, storage or Tauri calls. */
(function (root) {
  'use strict';

  function automaticServerProtocolRank(server) {
    const protocol = String(server?.protocol || '').toLowerCase();
    const security = String(server?.security || '').toLowerCase();
    // Measured latency dominates; prefer VLESS Reality when probes tie.
    if (protocol === 'vless' && security === 'reality') return 0;
    if (protocol === 'vless') return 1;
    if (protocol === 'hysteria2' || protocol === 'hy2') return 2;
    return 3;
  }

  function create(options = {}) {
    const mobileProfile = options.mobileProfile || 'mobile';
    const protocolRank = automaticServerProtocolRank;

    function isMobileNode(server) {
      return String(server?.network || '').toLowerCase() === 'xhttp';
    }

    // Keep regular nodes visible unless a subscription only offers mobile nodes.
    function desktopServers(servers) {
      const supported = Array.isArray(servers)
        ? servers.filter(server => server && server.supported !== false)
        : [];
      const main = supported.filter(server => !isMobileNode(server));
      return main.length ? main : supported;
    }

    function rankCandidates(list) {
      const latency = server => Number(server.ping) > 0
        ? Number(server.ping) : Number.POSITIVE_INFINITY;
      return [...(Array.isArray(list) ? list : [])].sort((a, b) =>
        latency(a) - latency(b) || protocolRank(a) - protocolRank(b)
      );
    }

    function mobileCandidates(servers) {
      return rankCandidates((Array.isArray(servers) ? servers : [])
        .filter(server => server && server.supported !== false && isMobileNode(server)));
    }

    function profileSelection(code) {
      if (code !== mobileProfile) return null;
      return {
        code: mobileProfile,
        name: 'Авто · Мобильный интернет',
        name_en: 'Auto · Mobile data',
        country: '',
        country_en: '',
        flag: '📶',
        ping: 0,
        protocol: 'vless',
        security: '',
        network: 'xhttp'
      };
    }

    function countryProfileServer(profile, servers) {
      const matches = desktopServers(servers)
        .filter(server => String(server.country_code || '').toUpperCase() === profile.code);
      if (!matches.length) return null;
      return {
        ...rankCandidates(matches)[0],
        name: profile.name,
        name_en: profile.name_en,
        country: profile.name,
        country_en: profile.name_en,
        country_code: profile.code,
        profile: 'country'
      };
    }

    return Object.freeze({
      automaticServerProtocolRank,
      isMobileNode,
      desktopServers,
      rankCandidates,
      mobileCandidates,
      profileSelection,
      countryProfileServer
    });
  }

  root.ByMeVPNServerSelection = Object.freeze({ create, automaticServerProtocolRank });
})(window);
