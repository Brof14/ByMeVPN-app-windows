/** Pure subscription, trial and renewal presentation rules shared by UI and tests. */

export function subscriptionRemaining(sub, now = Date.now()) {
  const seconds = sub?.seconds_remaining;
  if (!Number.isFinite(seconds)) return null;
  if (seconds <= 0) return 0;
  const syncedAt = sub._receivedAt;
  if (!Number.isFinite(syncedAt)) return seconds;
  return Math.max(0, seconds - Math.floor(Math.max(0, now - syncedAt) / 1000));
}

export function subscriptionExpired(sub, now = Date.now()) {
  return subscriptionRemaining(sub, now) === 0;
}


export function homeNoPlanPresentation(sub, trialBusy = false, subscriptionBusy = false, translate = (ru) => ru) {
  const reason = String(sub?.trial_unavailable_reason ?? sub?.trialUnavailableReason ?? '');
  if (!sub || sub.status === 'unknown') {
    return {
      heading: subscriptionBusy
        ? translate('Проверяем подписку…', 'Checking subscription…')
        : translate('Не удалось проверить подписку', 'Could not check subscription'),
      description: subscriptionBusy
        ? translate('Загружаем данные аккаунта.', 'Loading account details.')
        : translate('Повторите проверку, чтобы обновить данные аккаунта.', 'Retry to refresh your account details.'),
      button: subscriptionBusy
        ? translate('Проверяем…', 'Checking…')
        : translate('Повторить проверку', 'Retry status check'),
      action: 'refresh', disabled: subscriptionBusy
    };
  }
  if (trialBusy) {
    return {
      heading: translate('7 дней за 10 ₽', '7 days for 10 RUB'),
      description: translate('7 дней полного доступа за 10 ₽. Далее — 119 ₽ за 30 дней, только при отдельном согласии на автопродление.',
        '7 days of full access for 10 RUB. Then 119 RUB per 30 days, only with separate auto-renewal consent.'),
      button: translate('Создаём счёт…', 'Preparing payment…'), action: 'trial', disabled: true
    };
  }
  if (reason === 'trial_already_used') {
    return {
      heading: translate('Пробный период использован', 'Trial period used'),
      description: translate('Пробный период уже использован. Выберите тариф, чтобы продолжить пользоваться VPN.',
        'Your introductory period has been used. Choose a plan to continue using VPN.'),
      button: translate('Посмотреть тарифы', 'View plans'),
      action: 'plans', disabled: false
    };
  }
  if (reason === 'trial_activation_pending') {
    return {
      heading: translate('Проверяем активацию', 'Checking activation'),
      description: translate('Обновите статус через некоторое время.', 'Refresh your status in a little while.'),
      button: translate('Обновить статус', 'Refresh status'), action: 'refresh', disabled: false
    };
  }
  if (['eligibility_check_unavailable', 'device_confirmation_required', 'subscription_check_unavailable'].includes(reason)) {
    return {
      heading: translate('Подписка не активна', 'Subscription inactive'),
      description: translate('Не удалось проверить доступность предложения. Попробуйте ещё раз.',
        'Could not verify offer eligibility. Please try again.'),
      button: translate('Обновить статус', 'Refresh status'), action: 'refresh', disabled: false
    };
  }
  if (sub.trial_available === true) {
    return {
      heading: translate('7 дней за 10 ₽', '7 days for 10 RUB'),
      description: translate('7 дней полного доступа за 10 ₽. Далее — 119 ₽ за 30 дней, только при отдельном согласии на автопродление.',
        '7 days of full access for 10 RUB. Then 119 RUB per 30 days, only with separate auto-renewal consent.'),
      button: translate('Оформить за 10 ₽', 'Get started · 10 RUB'), action: 'trial', disabled: false
    };
  }
  return {
    heading: translate('Доступ не активен', 'Access inactive'),
    description: translate('Выберите подходящий тариф.', 'Choose a plan that works for you.'),
    button: translate('Посмотреть тарифы', 'View plans'), action: 'plans', disabled: false
  };
}


export function trialPagePresentation(sub, checking = false, activating = false, signedIn = true, offer = null, translate = (ru) => ru) {
  const reason = String(sub?.trial_unavailable_reason ?? sub?.trialUnavailableReason ?? '');
  const unknown = !sub || sub.status === 'unknown' || subscriptionExpired(sub);
  const hasAccess = ['active', 'trial', 'grace'].includes(sub?.status) && !subscriptionExpired(sub);
  const alreadyUsed = reason === 'trial_already_used';
  const offerTrial = Boolean(sub && !hasAccess && !unknown && sub.trial_available === true);
  const checkoutEnabled = offer?.checkout_enabled === true && offer?.available === true;
  const canPay = Boolean(signedIn && offerTrial && checkoutEnabled && !checking && !activating);
  const heading = hasAccess ? translate('Подписка активна', 'Subscription active')
    : alreadyUsed ? translate('Пробный период использован', 'Introductory offer used')
      : offerTrial ? translate('7 дней за 10 ₽', '7 days for 10 RUB')
        : checking ? translate('Проверяем предложение', 'Checking offer')
          : translate('Пробный период недоступен', 'Offer unavailable');
  const description = hasAccess
    ? translate('Доступ уже активен. Управляйте подпиской на главном экране.', 'Access is already active. Manage your subscription from the home screen.')
    : alreadyUsed
      ? translate('Предложение можно использовать один раз. Выберите основной тариф, чтобы продолжить пользоваться ByMeVPN.', 'The introductory offer is available once. Choose a regular plan to continue using ByMeVPN.')
      : offerTrial
        ? translate('Полный доступ на 7 дней для 2 устройств. Оплата проходит напрямую через защищённую страницу ЮKassa — Telegram для покупки не нужен.', 'Full access for 7 days on 2 devices. Payment opens directly through YooKassa secure checkout; Telegram is not required.')
        : checking
          ? translate('Проверяем доступность предложения для вашего аккаунта.', 'Checking offer availability for your account.')
          : translate('Для продолжения выберите основной тариф или обновите статус аккаунта.', 'Choose a regular plan or refresh your account status to continue.');
  return {
    heading, description, offerTrial, checkoutEnabled, canPay, alreadyUsed, hasAccess,
    showCheckout: Boolean(canPay),
    payDisabled: !canPay || activating,
    payLabel: activating ? translate('Создаём счёт…', 'Preparing payment…') : translate('Оплатить 10 ₽', 'Pay 10 RUB'),
    showCheck: Boolean(offerTrial && checkoutEnabled),
    showPlans: true
  };
}


export function renewalStatusPresentation(value, translate = (ru) => ru) {
  if (value === true) return {
    label: translate('Автопродление включено', 'Auto-renewal enabled'),
    short: translate('Включено', 'Enabled'),
    badgeClass: 'badge-auto-renew'
  };
  if (value === false) return {
    label: translate('Автопродление отключено', 'Auto-renewal disabled'),
    short: translate('Отключено', 'Disabled'),
    badgeClass: 'renewal-status-neutral'
  };
  // Unknown is not an error, a failed payment, or proof of disabled renewal.
  return {
    label: translate('Информация об автопродлении недоступна',
      'Auto-renewal information unavailable'),
    short: translate('Информация недоступна', 'Information unavailable'),
    badgeClass: 'renewal-status-neutral'
  };
}

export function renewalPagePresentation(checked, refreshing, enabled, canEnable, translate = (ru) => ru) {
  const status = refreshing ? translate('Проверяем…', 'Checking…')
    : !checked ? translate('Не удалось проверить', 'Could not check')
      : enabled === true ? translate('Включено', 'On')
        : enabled === false ? translate('Отключено', 'Off')
          : translate('Не удалось проверить', 'Could not check');
  return {
    statusLine: `${translate('Статус:', 'Status:')} ${status}`,
    showCancel: checked && enabled === true,
    showEnable: checked && enabled === false && canEnable === true,
    showTelegram: false,
    showPricing: checked && enabled === false && canEnable === false,
    showSavedMethodHint: checked && enabled === false && canEnable === false,
    refreshLabel: refreshing ? translate('Обновляем…', 'Refreshing…')
      : translate('Обновить статус', 'Refresh status')
  };
}

