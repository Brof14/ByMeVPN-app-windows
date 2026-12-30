/** Product terms must match the authenticated Android V2 catalogue. */
export const VERIFIED_PLAN_TYPES = Object.freeze({
  month: { sku: '1m', days: 30, months: 1 },
  quarter: { sku: '3m', days: 90, months: 3 },
  half_year: { sku: '6m', days: 180, months: 6 },
  year: { sku: '12m', days: 360, months: 12 }
});

/** Pure pricing presentation helpers; locale formatting is injected by the UI. */
// Pricing Matrix UI Calculation
export function priceNoteForOffer(code, offer, uiText) {
  if (!offer || !Number.isFinite(offer.price) || offer.price <= 0 || !Number.isFinite(offer.days) || offer.days <= 0) return uiText('Тариф пока недоступен', 'Plan unavailable');
  // Android displays the server-confirmed price per 30 days, rounded up.
  const monthly = Math.ceil(offer.price * 30 / offer.days);
  const price = uiText(`${monthly} ₽`, `${monthly} RUB`);
  if (code === 'month') return uiText(`${price} за месяц`, `${price} per month`);
  return uiText(`${price} / месяц`, `${price}/month`);
}

export function androidBestValuePlan(offers) {
  const codes = Object.keys(VERIFIED_PLAN_TYPES);
  const confirmed = codes.map(code => ({ code, offer: offers?.[code], terms: VERIFIED_PLAN_TYPES[code] }));
  if (confirmed.some(({ offer, terms }) => !offer || !Number.isSafeInteger(offer.price) || offer.price <= 0 || offer.days !== terms.days)) return null;
  return confirmed.reduce((best, current) =>
    current.offer.price / current.terms.days < best.offer.price / best.terms.days ? current : best
  ).code;
}

export function pricingCatalogPresentation(appState, offers, uiText) {
  if (appState.pricingLoading) {
    return {
      message: appState.catalogReady
        ? uiText('Обновляем цены…', 'Updating prices…')
        : uiText('Загружаем тарифы…', 'Loading plans…'),
      retry: false
    };
  }
  if (appState.pricingLoadError) return { message: appState.pricingLoadError, retry: true };
  if (!appState.catalogReady || !Object.keys(offers || {}).length) {
    return {
      message: uiText('Тарифы для выбранного числа устройств пока недоступны.', 'Plans for the selected number of devices are not available yet.'),
      retry: true
    };
  }
  return { message: '', retry: false };
}

