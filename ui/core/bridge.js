/* A single native boundary. No web fallback may simulate VPN, auth or account state. */
window.ByMeVPNInvoke = async function invoke(cmd, args = {}) {
  const invoker =
    window.__TAURI__?.core?.invoke ||
    window.__TAURI__?.invoke ||
    window.__TAURI_INTERNALS__?.invoke;

  if (typeof invoker === 'function') {
    return await invoker(cmd, args);
  }

  throw new Error('Приложение ByMeVPN должно быть открыто через Windows-клиент.');
};
