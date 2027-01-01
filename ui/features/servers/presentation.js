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

  root.ByMeVPNServerPresentation = Object.freeze({
    protocolLabel,
    transportLabel,
    friendlyLabel
  });
})(window);
