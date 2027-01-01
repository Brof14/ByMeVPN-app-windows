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

    // Mirror Android's balanced automatic choice: keep only nodes close to the
    // best measured latency, prefer one node per country, then shard installs
    // deterministically so new clients do not all converge on the first node.
    function pickBalancedServer(servers, installSeed) {
      const source = Array.isArray(servers)
        ? servers.filter(server => server && server.supported !== false)
        : [];
      if (!source.length) return null;

      const healthy = source.filter(server => {
        const check = server.connection_check ?? server.connectionCheck ?? 0;
        return Number(check) >= 0;
      });
      const candidates = healthy.length ? healthy : source;
      const codeOf = server => String(server.code ?? server.nodeCode ?? '');
      const countryOf = server => {
        const country = String(server.country_code ?? server.countryCode ?? '').trim().toUpperCase();
        return country || codeOf(server);
      };
      const pingOf = server => Number(server.ping ?? server.ping_ms ?? server.pingMs);
      const measured = candidates
        .filter(server => Number.isFinite(pingOf(server)) && pingOf(server) > 0)
        .sort((a, b) =>
          pingOf(a) - pingOf(b) ||
          Math.max(Number(a.load_percent ?? a.loadPercent) || 0, 0) -
            Math.max(Number(b.load_percent ?? b.loadPercent) || 0, 0) ||
          codeOf(a).localeCompare(codeOf(b))
        );

      let pool;
      if (measured.length) {
        const bestPing = pingOf(measured[0]);
        const toleranceMs = Math.max(25, Math.floor(bestPing / 4));
        const close = measured.filter(server => pingOf(server) <= bestPing + toleranceMs);
        const uniqueCountries = [];
        const seenCountries = new Set();
        for (const server of close) {
          const country = countryOf(server);
          if (!seenCountries.has(country)) {
            seenCountries.add(country);
            uniqueCountries.push(server);
          }
        }
        const uniqueNodeCodes = new Set(uniqueCountries.map(codeOf));
        pool = [...uniqueCountries, ...close.filter(server => !uniqueNodeCodes.has(codeOf(server)))]
          .slice(0, 3);
      } else {
        const loadRanked = [...candidates].sort((a, b) => {
          const load = server => {
            const value = Number(server.load_percent ?? server.loadPercent);
            return Number.isInteger(value) && value >= 0 && value <= 100
              ? value
              : Number.POSITIVE_INFINITY;
          };
          return load(a) - load(b) ||
            countryOf(a).localeCompare(countryOf(b)) ||
            codeOf(a).localeCompare(codeOf(b));
        });
        const uniqueCountries = [];
        const seenCountries = new Set();
        for (const server of loadRanked) {
          const country = countryOf(server);
          if (!seenCountries.has(country)) {
            seenCountries.add(country);
            uniqueCountries.push(server);
          }
        }
        const uniqueNodeCodes = new Set(uniqueCountries.map(codeOf));
        pool = [...uniqueCountries, ...loadRanked.filter(server => !uniqueNodeCodes.has(codeOf(server)))]
          .slice(0, 3);
      }

      if (!pool.length) return null;
      if (pool.length === 1) return pool[0];

      // Kotlin String.hashCode() uses the same UTF-16 code units as charCodeAt.
      // Math.floorMod is reproduced explicitly for negative 32-bit hashes.
      const seed = String(installSeed || '').trim() || 'bymevpn-auto';
      let hash = 0;
      for (let index = 0; index < seed.length; index += 1) {
        hash = (Math.imul(hash, 31) + seed.charCodeAt(index)) | 0;
      }
      const selectedIndex = ((hash % pool.length) + pool.length) % pool.length;
      return pool[selectedIndex] || null;
    }

    return Object.freeze({
      automaticServerProtocolRank,
      isMobileNode,
      desktopServers,
      rankCandidates,
      mobileCandidates,
      profileSelection,
      countryProfileServer,
      pickBalancedServer
    });
  }

  root.ByMeVPNServerSelection = Object.freeze({ create, automaticServerProtocolRank });
})(window);
