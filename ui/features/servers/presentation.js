/* Pure server-card presentation: protocol, transport and safe labels. */
(function (root) {
  'use strict';

  function protocolLabel(server) {
    const protocol = String(server?.protocol || 'vless').toLowerCase();
    const security = String(server?.security || '').toLowerCase();
    if (protocol === 'hysteria2' || protocol === 'hy2') return 'Hysteria 2';
    if (protocol === 'vless' && security === 'reality') return 'VLESS Reality';
    if (protocol === 'vless' && security === 'tls') return 'VLESS TLS';
    return protocol.toUpperCase();
  }

  function transportLabel(server) {
    const network = String(server?.network || '').toLowerCase();
    if (network === 'grpc') return 'gRPC';
    if (network === 'xhttp') return 'XHTTP';
    if (network === 'ws') return 'WebSocket';
    if (network === 'httpupgrade') return 'HTTPUpgrade';
    if (network === 'hysteria' || network === 'udp') return 'QUIC';
    if (network === 'tcp' || network === 'raw') return 'TCP';
    return '';
  }

  function friendlyLabel(value) {
    const raw = String(value || '').trim();
    if (!raw) return '';
    // Technical hostnames, domains, IPs and ports stay out of user-facing labels.
    if (/[.:\/]/.test(raw)) return '';
    return raw;
  }

  function modeHint(code, mobileProfile, text) {
    if (code === mobileProfile) return text('Для раздачи с телефона', 'For phone tethering');
    if (code === 'auto') return text('Ближайший по скорости', 'Fastest right now');
    return text('Постоянный сервер', 'Fixed server');
  }

  function displayName(server, language, text) {
    if (!server || server.code === 'auto') return text('Автоматически', 'Automatic');
    if (server.profile === 'country') {
      return (language === 'en' ? server.name_en : server.name) || server.code;
    }
    if (language !== 'en') {
      return friendlyLabel(server.name) || friendlyLabel(server.country) || server.code;
    }
    const serverName = friendlyLabel(server.name_en);
    if (serverName && serverName !== server.country_en) return serverName;
    const country = friendlyLabel(server.country_en) ||
      friendlyLabel(server.country) || friendlyLabel(server.name) || server.code;
    const city = friendlyLabel(server.city_en);
    return city ? country + ' • ' + city : country;
  }

  function automaticSubtitle(selectedServer, vpnConnected, metrics, autoSelectedServer, text) {
    const autoChosen = selectedServer?.code === 'auto';
    const rawName = !autoChosen ? ''
      : String(vpnConnected
        ? (metrics?.server_name || '')
        : (autoSelectedServer?.name || '')).trim();
    const selectedName = friendlyLabel(rawName) ||
      (vpnConnected && selectedServer?.code === 'auto' ? friendlyLabel(metrics?.country) : '');
    if (!selectedName) return text('Подберём сервер', 'We will choose a server');
    const ping = Number(autoSelectedServer?.ping) || Number(autoSelectedServer?.rtt_ms) || 0;
    const suffix = Number.isFinite(ping) && ping > 0 ? ` · ${ping} ms` : '';
    return text(`Выбран сервер: ${selectedName}${suffix}`, `Selected server: ${selectedName}${suffix}`);
  }

  root.ByMeVPNServerPresentation = Object.freeze({
    protocolLabel,
    transportLabel,
    friendlyLabel,
    modeHint,
    displayName,
    automaticSubtitle
  });
})(window);
