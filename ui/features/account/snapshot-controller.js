/* Coalesced account/device refreshes with session and device-generation guards. */
(function (root) {
  'use strict';

  function create(dependencies) {
    const {
      state,
      invoke,
      updateDevicesUi,
      updateVpnUi,
      updateUserUi,
      updateSubscriptionUi,
      setSubscription,
      subscriptionExpired,
      showToast
    } = dependencies;
    let inFlight = null;

    async function refresh(notify = false) {
      if (!state.user) return;
      const epoch = state.sessionEpoch;
      const pending = inFlight;
      if (pending?.epoch === epoch) {
        // Startup, window focus, expiry and retry can all request a snapshot.
        // Share one native request and promote its notification intent.
        if (notify) pending.notify = true;
        return pending.promise;
      }

      const entry = { epoch, notify, promise: null };
      entry.promise = perform(entry);
      inFlight = entry;
      try {
        return await entry.promise;
      } finally {
        if (inFlight === entry) inFlight = null;
      }
    }

    async function perform(entry) {
      const { epoch } = entry;
      const devicesGeneration = ++state.devicesRefreshGeneration;
      state.devicesRefreshing = true;
      updateDevicesUi();
      state.subscriptionRefreshCount += 1;
      if (!state.subscription ||
          state.subscription.status === 'unknown' ||
          subscriptionExpired(state.subscription)) {
        updateVpnUi();
      }

      try {
        const data = await invoke('account_snapshot');
        if (epoch !== state.sessionEpoch) return;
        if (data) {
          if (data.user) state.user = data.user;
          if (data.subscription) setSubscription(data.subscription);
          if (devicesGeneration === state.devicesRefreshGeneration) {
            const available = data.devices_supported !== false &&
              Array.isArray(data.devices);
            state.devices = available ? data.devices : [];
            state.devicesSupported = available;
            state.devicesUnavailable = !available;
            state.devicesLoaded = true;
          }
          updateUserUi();
          updateSubscriptionUi();
          updateDevicesUi();
          updateVpnUi();
          if (entry.notify) showToast('Данные аккаунта обновлены');
        } else if (devicesGeneration === state.devicesRefreshGeneration) {
          markDevicesUnavailable();
          updateDevicesUi();
        }
      } catch (error) {
        if (epoch === state.sessionEpoch &&
            devicesGeneration === state.devicesRefreshGeneration) {
          markDevicesUnavailable();
          updateDevicesUi();
        }
        if (entry.notify && epoch === state.sessionEpoch) {
          showToast(
            typeof error === 'string' ? error : 'Не удалось обновить аккаунт',
            true
          );
        }
      } finally {
        state.subscriptionRefreshCount = Math.max(
          0,
          state.subscriptionRefreshCount - 1
        );
        if (epoch === state.sessionEpoch) {
          if (devicesGeneration === state.devicesRefreshGeneration) {
            state.devicesRefreshing = false;
            updateDevicesUi();
          }
          updateVpnUi();
        }
      }
    }

    function markDevicesUnavailable() {
      state.devices = [];
      state.devicesSupported = false;
      state.devicesUnavailable = true;
      state.devicesLoaded = true;
    }

    return Object.freeze({ refresh });
  }

  root.ByMeVPNAccountSnapshotController = Object.freeze({ create });
})(window);
