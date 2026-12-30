/* Kill Switch UI/controller boundary. The privileged service remains authoritative. */
(function (root) {
  'use strict';

  function create(dependencies) {
    const { state, invoke, document, uiText, I18N, showToast } = dependencies;

    function killSwitchDescription(status) {
      const value = status && status.kill_switch ? status.kill_switch.state : '';
      const connected = status?.vpn?.connected === true;
      const phase = String(status?.vpn?.state || status?.vpn?.phase || '').toLowerCase();
      const connecting = ['starting', 'repairing'].includes(phase);
      if (value === 'active') return uiText(I18N.ru.killswitch_active, I18N.en.killswitch_active);
      if (state.settings.killSwitch === true && !connected && connecting) {
        return uiText(I18N.ru.killswitch_arming, I18N.en.killswitch_arming);
      }
      if (state.settings.killSwitch === true && !connected) {
        return uiText(I18N.ru.killswitch_next_connect, I18N.en.killswitch_next_connect);
      }
      if (state.settings.killSwitch === true && connected && value === 'disabled') {
        return uiText(I18N.ru.killswitch_arming, I18N.en.killswitch_arming);
      }
      switch (value) {
        case 'disabled':
          return uiText(I18N.ru.killswitch_off, I18N.en.killswitch_off);
        case 'arming':
          return uiText(I18N.ru.killswitch_arming, I18N.en.killswitch_arming);
        case 'active':
          return uiText(I18N.ru.killswitch_active, I18N.en.killswitch_active);
        case 'recovering':
          return uiText(I18N.ru.killswitch_recovering, I18N.en.killswitch_recovering);
        case 'failed':
          return uiText(I18N.ru.killswitch_failed, I18N.en.killswitch_failed);
        case 'recovery_required':
          return uiText(I18N.ru.killswitch_recovery, I18N.en.killswitch_recovery);
        default:
          return uiText('Проверяем состояние…', 'Checking the current state…');
      }
    }

    function applyKillSwitchStatus(status) {
      const input = document.getElementById('set-killswitch');
      const label = document.getElementById('killswitch-status');
      state.killSwitchStatus = status;
      if (input) {
        input.checked = state.settings.killSwitch === true;
        input.disabled = false;
      }
      if (label) label.textContent = killSwitchDescription(status);
    }

    function serviceStatusText(status) {
      const vpn = status && status.vpn ? status.vpn : null;
      if (!vpn) return uiText(I18N.ru.service_unavailable, I18N.en.service_unavailable);
      const connection = vpn.connected
        ? uiText(I18N.ru.service_connected, I18N.en.service_connected)
        : vpn.state === 'failed'
          ? uiText(I18N.ru.service_failed, I18N.en.service_failed)
          : uiText(I18N.ru.service_ready, I18N.en.service_ready);
      return [
        `VPN: ${connection}`,
        vpn.routes_v4
          ? uiText(I18N.ru.service_ipv4_inside, I18N.en.service_ipv4_inside)
          : uiText(I18N.ru.service_ipv4_outside, I18N.en.service_ipv4_outside),
        vpn.ipv6_protected
          ? uiText(I18N.ru.service_ipv6_inside, I18N.en.service_ipv6_inside)
          : uiText(I18N.ru.service_ipv6_outside, I18N.en.service_ipv6_outside),
        vpn.dns_servers > 0
          ? uiText(I18N.ru.service_dns_inside, I18N.en.service_dns_inside)
          : uiText(I18N.ru.service_dns_outside, I18N.en.service_dns_outside)
      ].join(' · ');
    }

    function hasLiveOrStartingTunnel(status) {
      const phase = String(status?.vpn?.state || status?.vpn?.phase || '').toLowerCase();
      return state.vpnConnected === true ||
        status?.vpn?.connected === true ||
        ['starting', 'repairing'].includes(phase);
    }

    async function refreshAdvancedStatus() {
      const input = document.getElementById('set-killswitch');
      const label = document.getElementById('killswitch-status');
      const serviceLabel = document.getElementById('service-status');
      try {
        // One authoritative service snapshot drives both rows; do not make two
        // named-pipe calls for fields that are returned by the same command.
        const status = await invoke('service_status');
        applyKillSwitchStatus(status);
        if (serviceLabel) serviceLabel.textContent = serviceStatusText(status);
        return status;
      } catch (_) {
        state.killSwitchStatus = null;
        if (input) {
          input.checked = state.settings.killSwitch === true;
          input.disabled = true;
        }
        if (label) label.textContent = uiText(I18N.ru.killswitch_unavailable, I18N.en.killswitch_unavailable);
        if (serviceLabel) serviceLabel.textContent = uiText(I18N.ru.service_unavailable, I18N.en.service_unavailable);
        return null;
      }
    }

    async function setKillSwitchEnabled(enabled) {
      const input = document.getElementById('set-killswitch');
      const previous = state.settings.killSwitch === true;
      let changedInService = false;
      if (input) input.disabled = true;
      try {
        if (enabled) {
          // A disconnected preference must remain editable while the service
          // is unavailable. When either the local state or service snapshot
          // says the tunnel is live, change the WFP policy immediately.
          const current = await invoke('kill_switch_status').catch(() => null);
          // A tunnel that is already starting owns the engine operation lock.
          // Send the change through the same serialized service path so it is
          // applied immediately after start instead of waiting for the next
          // manual connection.
          if (hasLiveOrStartingTunnel(current)) {
            await invoke('kill_switch_set', { enabled: true });
            changedInService = true;
          }
        } else {
          await invoke('kill_switch_set', { enabled: false });
          changedInService = true;
        }

        await invoke('save_setting', { key: 'killSwitch', value: enabled });
        state.settings.killSwitch = enabled;
        await refreshAdvancedStatus();
      } catch (error) {
        if (changedInService) {
          await invoke('kill_switch_set', { enabled: previous }).catch(() => {});
        }
        state.settings.killSwitch = previous;
        await refreshAdvancedStatus();
        showToast(typeof error === 'string' ? error
          : uiText('Не удалось изменить защиту. Настройка не сохранена.', 'Could not change protection. The setting was not saved.'), true);
      } finally {
        // Keep the control disabled when the authoritative service snapshot
        // is unavailable. Re-enabling it here would make a failed WFP update
        // look like a usable toggle.
        if (input) input.disabled = state.killSwitchStatus == null;
      }
    }

    return Object.freeze({ refreshAdvancedStatus, setKillSwitchEnabled });
  }

  root.ByMeVPNProtectionController = Object.freeze({ create });
})(window);
