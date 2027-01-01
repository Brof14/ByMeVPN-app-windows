/* VPN connectivity state, polling and window lifecycle. */
(function (root) {
  'use strict';

  function create(dependencies) {
    const {
      state,
      invoke,
      document,
      uiText,
      I18N,
      updateVpnUi,
      autoReconnectController,
      refreshAccountSnapshot,
      setIntervalFn = setInterval,
      clearIntervalFn = clearInterval
    } = dependencies;

    async function checkVpnStatus() {
      if (state.connectionBusy) return;
      const epoch = state.sessionEpoch;
      const sequence = state.vpnSequence;
      try {
        const status = await invoke('vpn_status');
        if (epoch !== state.sessionEpoch || sequence !== state.vpnSequence || state.connectionBusy) return;
        const wasConnected = state.vpnConnected;
        if (status && status.connected) {
          state.vpnVerified = status.verified === true;
          state.vpnConnected = true;
          state.vpnPhase = 'connected';
          state.connectedSeconds = status.connected_seconds || 0;
          state.metrics = status;
          if (!state.timerInterval) startLiveTimer();
          if (!state.pollInterval) startStatusPolling();
        } else {
          // A single "not connected" report can be the service repairing
          // routes. Require two consecutive misses before declaring a drop.
          if (wasConnected) {
            state.statusMisses += 1;
            if (state.statusMisses < 2) {
              state.vpnVerified = false;
              updateVpnUi();
              return;
            }
          }
          state.statusMisses = 0;
          state.vpnVerified = false;
          state.vpnConnected = false;
          if (state.timerInterval) {
            clearIntervalFn(state.timerInterval);
            state.timerInterval = null;
          }
          if (state.pollInterval) {
            clearIntervalFn(state.pollInterval);
            state.pollInterval = null;
          }
          if (wasConnected) handleServerDrop(status?.proof);
        }
        updateVpnUi();
      } catch (_) {
        // An offline status request is not proof that the tunnel has dropped.
      }
    }

    function handleServerDrop(proof) {
      state.drops += 1;
      if (state.timerInterval) {
        clearIntervalFn(state.timerInterval);
        state.timerInterval = null;
      }
      if (state.pollInterval) {
        clearIntervalFn(state.pollInterval);
        state.pollInterval = null;
      }
      state.vpnConnected = false;
      state.vpnVerified = false;
      state.vpnPhase = 'idle';
      state.autoReconnectPending = state.settings.autoReconnect === true;
      const retrying = state.autoReconnectPending && autoReconnectController.start();
      if (!retrying) state.autoReconnectPending = false;
      state.connectionError = retrying
        ? uiText(I18N.ru.auto_reconnect_retry, I18N.en.auto_reconnect_retry)
        : proof === 'network_recovery_required'
          ? uiText('Сеть восстановлена. Нажмите, чтобы подключиться снова.',
            'The network is back. Click to connect again.')
          : uiText(I18N.ru.auto_reconnect_manual, I18N.en.auto_reconnect_manual);
      updateVpnUi();
    }

    function startStatusPolling() {
      if (state.pollInterval) clearIntervalFn(state.pollInterval);
      const epoch = state.sessionEpoch;
      const interval = setIntervalFn(async () => {
        if (epoch !== state.sessionEpoch || state.pollInterval !== interval) {
          clearIntervalFn(interval);
          if (state.pollInterval === interval) state.pollInterval = null;
          return;
        }
        if (state.vpnConnected && !state.connectionBusy &&
            !document.hidden && !state.pollBusy) {
          const sequence = state.vpnSequence;
          state.pollBusy = true;
          try {
            const status = await invoke('vpn_status');
            if (epoch !== state.sessionEpoch || sequence !== state.vpnSequence ||
                state.connectionBusy || state.pollInterval !== interval) return;
            state.pollFailures = 0;
            state.vpnVerified = status?.connected === true && status?.verified === true;
            if (status) {
              const wasConnected = state.vpnConnected;
              const connected = status.connected === true;
              // One failed status is tolerated while the service repairs the
              // adapter. Two consecutive misses trigger recovery.
              if (connected) state.statusMisses = 0;
              else if (wasConnected) state.statusMisses += 1;
              if (!connected && wasConnected && state.statusMisses < 2) {
                state.metrics = status;
                return;
              }
              state.vpnConnected = connected;
              state.metrics = status;
              state.connectedSeconds = status.connected_seconds || 0;
              if (state.vpnConnected) {
                state.vpnPhase = 'connected';
                state.connectionError = null;
                if (!state.timerInterval) startLiveTimer();
                updateVpnUi();
              } else if (wasConnected) {
                updateVpnUi();
                handleServerDrop(status?.proof);
              }
            }
          } catch (_) {
            if (epoch === state.sessionEpoch && sequence === state.vpnSequence &&
                state.pollInterval === interval && !state.connectionBusy) {
              state.pollFailures += 1;
              if (state.pollFailures >= 3) {
                state.vpnVerified = false;
                updateVpnUi();
              }
            }
          } finally {
            state.pollBusy = false;
          }
        }
      }, 5000);
      state.pollInterval = interval;
    }

    function startLiveTimer() {
      if (state.timerInterval) clearIntervalFn(state.timerInterval);
      state.timerInterval = setIntervalFn(() => {
        state.connectedSeconds += 1;
        const timer = document.getElementById('vpn-live-timer');
        if (timer) timer.textContent = formatTime(state.connectedSeconds);
      }, 1000);
    }

    function formatTime(seconds) {
      const hours = Math.floor(seconds / 3600);
      const minutes = Math.floor((seconds % 3600) / 60);
      const remainder = seconds % 60;
      const pad = value => String(value).padStart(2, '0');
      return `${pad(hours)}:${pad(minutes)}:${pad(remainder)}`;
    }

    function handleVisibilityChange() {
      if (document.hidden) {
        if (state.pollInterval) {
          clearIntervalFn(state.pollInterval);
          state.pollInterval = null;
        }
        if (state.timerInterval) {
          clearIntervalFn(state.timerInterval);
          state.timerInterval = null;
        }
        return Promise.resolve();
      }

      let statusRefresh = Promise.resolve();
      if (state.vpnConnected) {
        if (!state.pollInterval) startStatusPolling();
        if (!state.timerInterval) startLiveTimer();
        // The local timer is paused while the window is hidden. Refresh the
        // authoritative service uptime instead of trying to count hidden
        // seconds with a JavaScript interval.
        statusRefresh = checkVpnStatus();
      }
      if (state.user) void refreshAccountSnapshot();
      return statusRefresh;
    }

    document.addEventListener('visibilitychange', handleVisibilityChange);

    return Object.freeze({
      checkVpnStatus,
      handleServerDrop,
      startStatusPolling,
      startLiveTimer,
      formatTime,
      handleVisibilityChange
    });
  }

  root.ByMeVPNVpnHealthController = Object.freeze({ create });
})(window);
