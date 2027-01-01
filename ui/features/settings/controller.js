/* Persistence and rendering for user preferences. Side effects stay behind injected boundaries. */
(function (root) {
  'use strict';

  function create(dependencies) {
    const {
      state,
      invoke,
      document,
      uiText,
      I18N,
      autoReconnectController,
      updateVpnUi,
      updateSplitTunnelSummary,
      updateSplitToolbar,
      applyLanguage,
      scheduleUpdateChecks,
      showToast
    } = dependencies;

    function applySettingsToUi() {
      const settings = state.settings;
      const setAuto = document.getElementById('set-autostart');
      const setAutoConnect = document.getElementById('set-autoconnect');
      const setAutoReconnect = document.getElementById('set-auto-reconnect');
      const setBackground = document.getElementById('set-background');
      const setBypass = document.getElementById('set-bypass');
      const setDnsMode = document.getElementById('set-dns-mode');
      const setAdBlock = document.getElementById('set-adblock');
      const setSplitTunnel = document.getElementById('set-split-tunnel');

      if (setSplitTunnel) setSplitTunnel.checked = settings.splitTunneling === true;
      updateSplitTunnelSummary();
      updateSplitToolbar();

      if (setAuto) setAuto.checked = settings.autoStart === true;
      if (setAutoConnect) setAutoConnect.checked = settings.autoConnect === true;
      if (setAutoReconnect) setAutoReconnect.checked = settings.autoReconnect !== false;
      if (setBackground) setBackground.checked = settings.stayConnectedInBackground === true;
      if (setBypass) setBypass.checked = settings.bypassRu === true;
      if (setAdBlock) setAdBlock.checked = (settings.adBlock || 'recommended') !== 'none';
      if (setDnsMode) setDnsMode.value = settings.dnsMode || 'cloudflare';

      applyLanguage(settings.language || 'system');
    }

    async function handleSettingChange(key, value) {
      const previous = state.settings[key];
      let startupChanged = false;
      try {
        if (key === 'autoStart') {
          await invoke('set_startup', { enabled: value });
          startupChanged = true;
        }

        await invoke('save_setting', { key, value });
        state.settings[key] = value;

        if (key === 'language') applyLanguage(value);
        if (key === 'backgroundUpdates') scheduleUpdateChecks();

        if (key === 'autoReconnect') {
          if (!value) {
            autoReconnectController.cancel('disabled');
            state.autoReconnectPending = false;
            if (!state.vpnConnected) {
              state.connectionError = uiText(
                I18N.ru.auto_reconnect_manual,
                I18N.en.auto_reconnect_manual
              );
              updateVpnUi();
            }
          } else if (!state.vpnConnected && state.autoReconnectPending) {
            autoReconnectController.start();
          }
        }

        showToast(key === 'bypassRu'
          ? uiText(
              'Изменение маршрутизации применится при следующем подключении.',
              'Routing changes take effect on your next connection.'
            )
          : uiText('Настройки сохранены', 'Settings saved.'));
      } catch (error) {
        // Registry autostart and persisted app settings are two separate
        // operations. Roll the registry back when the second write fails.
        if (startupChanged) {
          await invoke('set_startup', { enabled: previous }).catch(() => {});
        }

        state.settings[key] = previous;
        applySettingsToUi();
        showToast(uiText(
          'Не удалось сохранить настройку. Изменение отменено.',
          'Could not save this setting. The change was reverted.'
        ), true);
      }
    }

    return Object.freeze({ handleSettingChange, applySettingsToUi });
  }

  root.ByMeVPNSettingsController = Object.freeze({ create });
})(window);
