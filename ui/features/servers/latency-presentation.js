/* Server latency presentation. Probe values are data; UI copy is injected. */
(function (root) {
  'use strict';

  function present(server, translate) {
    const text = translate;
    const measured = Number(server?.ping) || 0;
    const rtt = Number(server?.rtt_ms) || 0;
    const latency = measured > 0 ? measured : rtt > 0 ? rtt : measured;
    const tone = latency > 0 ? (latency <= 200 ? 'measured' : latency <= 350 ? 'medium' : 'slow')
      : latency === -2 ? 'failed'
        : latency === -3 ? 'checking'
          : latency === -4 ? 'queued' : 'unknown';
    const label = latency > 0 ? `${latency} ms`
      : latency === -2 ? text('Не удалось измерить', 'Could not measure')
        : latency === -3 ? text('Проверяем…', 'Checking…')
          : latency === -4 ? text('В очереди', 'Queued')
            : text('Не проверен', 'Not tested');
    // Keep median, range and packet loss together; one lucky handshake must
    // not hide an unstable path.
    const min = Number(server?.rtt_min_ms) || 0;
    const max = Number(server?.rtt_max_ms) || 0;
    const loss = Number(server?.rtt_loss_percent) || 0;
    const viaVpn = server?.ping_method === 'vpn_https';
    const range = min > 0 && max > min ? text(`, от ${min} до ${max} ms`, `, ${min} to ${max} ms`) : '';
    const unstable = loss > 0
      ? text(`, не ответило ${loss}% попыток`, `, ${loss}% of attempts did not answer`)
      : '';
    const title = latency > 0
      ? (viaVpn
        ? text(`Задержка через VPN: медиана ${latency} ms${range}${unstable}`,
            `Latency through the VPN: median ${latency} ms${range}${unstable}`)
        : text(`Сетевая задержка до сервера (TCP): медиана ${latency} ms${range}${unstable}`,
            `Round trip to the server (TCP): median ${latency} ms${range}${unstable}`))
      : label;
    return { latency, tone, label, title, aria: latency > 0 ? `${title}` : label };
  }

  root.ByMeVPNServerLatencyPresentation = present;
})(window);
