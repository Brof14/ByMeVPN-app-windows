(() => {
  'use strict';

  // Keep the same bounded backoff as Android's ReconnectPolicy.
  const RETRY_BACKOFF_MS = Object.freeze([1_500, 3_000, 6_000, 12_000, 20_000]);
  const OFFLINE_RECHECK_MS = 1_500;

  function create(options) {
    if (!options || typeof options.connect !== 'function') {
      throw new TypeError('Auto reconnect requires a connect callback.');
    }

    let timer = null;
    let generation = 0;
    let attemptIndex = 0;
    let activeSession = null;
    let running = false;

    function clearTimer() {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
    }

    function stop(token) {
      if (token !== undefined && token !== generation) return;
      clearTimer();
      running = false;
      attemptIndex = 0;
      activeSession = null;
    }

    function isCurrent(token) {
      if (!running || token !== generation) return false;
      if (options.getSessionKey && options.getSessionKey() !== activeSession) {
        stop(token);
        return false;
      }
      if (!options.isEnabled() || !options.isEligible() || options.isConnected()) {
        stop(token);
        return false;
      }
      return true;
    }

    function schedule(token, delay) {
      if (!isCurrent(token)) return;
      clearTimer();
      timer = setTimeout(() => {
        timer = null;
        return run(token);
      }, delay);
    }

    async function run(token) {
      if (!isCurrent(token)) return;
      if (options.isBusy && options.isBusy()) {
        schedule(token, OFFLINE_RECHECK_MS);
        return;
      }

      let hasNetwork = false;
      try {
        hasNetwork = (await options.hasNetwork()) === true;
      } catch (_) {
        hasNetwork = false;
      }
      if (!isCurrent(token)) return;
      if (!hasNetwork) {
        schedule(token, OFFLINE_RECHECK_MS);
        return;
      }

      try {
        await options.connect();
      } catch (_) {
        // The UI owns error presentation; reconnect attempts remain silent.
      }

      if (!isCurrent(token)) return;
      if (options.isConnected()) {
        stop(token);
        return;
      }

      attemptIndex = Math.min(attemptIndex + 1, RETRY_BACKOFF_MS.length - 1);
      schedule(token, RETRY_BACKOFF_MS[attemptIndex]);
    }

    function start() {
      stop();
      generation += 1;
      if (!options.isEnabled() || !options.isEligible() || options.isConnected()) {
        return false;
      }
      activeSession = options.getSessionKey ? options.getSessionKey() : null;
      running = true;
      schedule(generation, RETRY_BACKOFF_MS[attemptIndex]);
      return running;
    }

    function cancel() {
      generation += 1;
      stop();
    }

    return Object.freeze({ start, cancel });
  }

  window.ByMeVPNAutoReconnect = Object.freeze({ create, RETRY_BACKOFF_MS });
})();
