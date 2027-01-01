/* Pure billing and renewal view models. No DOM, storage or Tauri calls. */
(function (root) {
  'use strict';

  const PLAN_TYPES = Object.freeze({
    month: Object.freeze({ sku: '1m', days: 30, months: 1 }),
    quarter: Object.freeze({ sku: '3m', days: 90, months: 3 }),
    half_year: Object.freeze({ sku: '6m', days: 180, months: 6 }),
    year: Object.freeze({ sku: '12m', days: 360, months: 12 })
  });

  function renewalStatus(value, text) {
    if (value === true) return {
      label: text('Автопродление включено', 'Auto-renewal enabled'),
      short: text('Включено', 'Enabled'),
      badgeClass: 'badge-auto-renew'
    };
    if (value === false) return {
      label: text('Автопродление отключено', 'Auto-renewal disabled'),
      short: text('Отключено', 'Disabled'),
      badgeClass: 'renewal-status-neutral'
    };
    return {
      label: text('Информация об автопродлении недоступна',
        'Auto-renewal information unavailable'),
      short: text('Информация недоступна', 'Information unavailable'),
      badgeClass: 'renewal-status-neutral'
    };
  }

  function renewalPage(checked, refreshing, enabled, canEnable, text) {
    const status = refreshing ? text('Проверяем…', 'Checking…')
      : !checked ? text('Не удалось проверить', 'Could not check')
        : enabled === true ? text('Включено', 'On')
          : enabled === false ? text('Отключено', 'Off')
            : text('Не удалось проверить', 'Could not check');
    return {
      statusLine: `${text('Статус:', 'Status:')} ${status}`,
      showCancel: checked && enabled === true,
      showEnable: checked && enabled === false && canEnable === true,
      showTelegram: false,
      showPricing: checked && enabled === false && canEnable === false,
      showSavedMethodHint: checked && enabled === false && canEnable === false,
      refreshLabel: refreshing ? text('Обновляем…', 'Refreshing…')
        : text('Обновить статус', 'Refresh status')
    };
  }

  function priceNoteForOffer(code, offer, text) {
    if (!offer || !Number.isFinite(offer.price) || offer.price <= 0 ||
        !Number.isFinite(offer.days) || offer.days <= 0) {
      return text('Тариф пока недоступен', 'Plan unavailable');
    }
    const monthly = Math.ceil(offer.price * 30 / offer.days);
    const price = text(`${monthly} ₽`, `${monthly} RUB`);
    if (code === 'month') return text(`${price} за месяц`, `${price} per month`);
    return text(`${price} / месяц`, `${price}/month`);
  }

  function androidBestValuePlan(offers, verifiedPlanTypes = PLAN_TYPES) {
    const codes = Object.keys(verifiedPlanTypes);
    const confirmed = codes.map(code => ({
      code,
      offer: offers?.[code],
      terms: verifiedPlanTypes[code]
    }));
    if (confirmed.some(({ offer, terms }) =>
      !offer || !Number.isSafeInteger(offer.price) || offer.price <= 0 ||
      offer.days !== terms.days
    )) return null;
    return confirmed.reduce((best, current) =>
      current.offer.price / current.terms.days < best.offer.price / best.terms.days
        ? current : best
    ).code;
  }

  function pricingCatalog(appState, offers, text) {
    if (appState.pricingLoading) {
      return {
        message: appState.catalogReady
          ? text('Обновляем цены…', 'Updating prices…')
          : text('Загружаем тарифы…', 'Loading plans…'),
        retry: false
      };
    }
    if (appState.pricingLoadError) return { message: appState.pricingLoadError, retry: true };
    if (!appState.catalogReady || !Object.keys(offers || {}).length) {
      return {
        message: text(
          'Тарифы для выбранного числа устройств пока недоступны.',
          'Plans for the selected number of devices are not available yet.'
        ),
        retry: true
      };
    }
    return { message: '', retry: false };
  }

  root.ByMeVPNBillingPresentation = Object.freeze({
    planTypes: PLAN_TYPES,
    renewalStatus,
    renewalPage,
    priceNoteForOffer,
    androidBestValuePlan,
    pricingCatalog
  });
})(window);
