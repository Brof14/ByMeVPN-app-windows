/* Pure access/trial view models. No DOM, storage or Tauri calls. */
(function (root) {
  'use strict';

  function homeNoPlan(sub, trialBusy = false, subscriptionBusy = false, translate) {
    const text = translate;
    const reason = String(sub?.trial_unavailable_reason ?? sub?.trialUnavailableReason ?? '');
    if (!sub || sub.status === 'unknown') {
      return {
        heading: subscriptionBusy
          ? text('Проверяем подписку…', 'Checking subscription…')
          : text('Не удалось проверить подписку', 'Could not check subscription'),
        description: subscriptionBusy
          ? text('Загружаем данные аккаунта.', 'Loading account details.')
          : text('Повторите проверку, чтобы обновить данные аккаунта.', 'Retry to refresh your account details.'),
        button: subscriptionBusy
          ? text('Проверяем…', 'Checking…')
          : text('Повторить проверку', 'Retry status check'),
        action: 'refresh',
        disabled: subscriptionBusy
      };
    }
    if (trialBusy) {
      return {
        heading: text('7 дней за 10 ₽', '7 days for 10 RUB'),
        description: text(
          '7 дней полного доступа за 10 ₽. Далее — 119 ₽ за 30 дней, только при отдельном согласии на автопродление.',
          '7 days of full access for 10 RUB. Then 119 RUB per 30 days, only with separate auto-renewal consent.'
        ),
        button: text('Создаём счёт…', 'Preparing payment…'),
        action: 'trial',
        disabled: true
      };
    }
    if (reason === 'trial_already_used') {
      return {
        heading: text('Пробный период использован', 'Trial period used'),
        description: text(
          'Пробный период уже использован. Выберите тариф, чтобы продолжить пользоваться VPN.',
          'Your introductory period has been used. Choose a plan to continue using VPN.'
        ),
        button: text('Посмотреть тарифы', 'View plans'),
        action: 'plans',
        disabled: false
      };
    }
    if (reason === 'trial_activation_pending') {
      return {
        heading: text('Проверяем активацию', 'Checking activation'),
        description: text('Обновите статус через некоторое время.', 'Refresh your status in a little while.'),
        button: text('Обновить статус', 'Refresh status'),
        action: 'refresh',
        disabled: false
      };
    }
    if ([
      'eligibility_check_unavailable',
      'device_confirmation_required',
      'subscription_check_unavailable'
    ].includes(reason)) {
      return {
        heading: text('Подписка не активна', 'Subscription inactive'),
        description: text(
          'Не удалось проверить доступность предложения. Попробуйте ещё раз.',
          'Could not verify offer eligibility. Please try again.'
        ),
        button: text('Обновить статус', 'Refresh status'),
        action: 'refresh',
        disabled: false
      };
    }
    if (sub.trial_available === true) {
      return {
        heading: text('7 дней за 10 ₽', '7 days for 10 RUB'),
        description: text(
          '7 дней полного доступа за 10 ₽. Далее — 119 ₽ за 30 дней, только при отдельном согласии на автопродление.',
          '7 days of full access for 10 RUB. Then 119 RUB per 30 days, only with separate auto-renewal consent.'
        ),
        button: text('Оформить за 10 ₽', 'Get started · 10 RUB'),
        action: 'trial',
        disabled: false
      };
    }
    return {
      heading: text('Доступ не активен', 'Access inactive'),
      description: text('Выберите подходящий тариф.', 'Choose a plan that works for you.'),
      button: text('Посмотреть тарифы', 'View plans'),
      action: 'plans',
      disabled: false
    };
  }

  function trialPage(sub, checking = false, activating = false, signedIn = true, offer = null, isExpired, translate) {
    const text = translate;
    const expired = typeof isExpired === 'function' ? isExpired(sub) : false;
    const reason = String(sub?.trial_unavailable_reason ?? sub?.trialUnavailableReason ?? '');
    const unknown = !sub || sub.status === 'unknown' || expired;
    const hasAccess = ['active', 'trial', 'grace'].includes(sub?.status) && !expired;
    const alreadyUsed = reason === 'trial_already_used';
    const offerTrial = Boolean(sub && !hasAccess && !unknown && sub.trial_available === true);
    const checkoutEnabled = offer?.checkout_enabled === true && offer?.available === true;
    const canPay = Boolean(signedIn && offerTrial && checkoutEnabled && !checking && !activating);
    const heading = hasAccess ? text('Подписка активна', 'Subscription active')
      : alreadyUsed ? text('Пробный период использован', 'Introductory offer used')
        : offerTrial ? text('7 дней за 10 ₽', '7 days for 10 RUB')
          : checking ? text('Проверяем предложение', 'Checking offer')
            : text('Пробный период недоступен', 'Offer unavailable');
    const description = hasAccess
      ? text(
          'Доступ уже активен. Управляйте подпиской на главном экране.',
          'Access is already active. Manage your subscription from the home screen.'
        )
      : alreadyUsed
        ? text(
            'Предложение можно использовать один раз. Выберите основной тариф, чтобы продолжить пользоваться ByMeVPN.',
            'The introductory offer is available once. Choose a regular plan to continue using ByMeVPN.'
          )
        : offerTrial
          ? text(
              'Полный доступ на 7 дней для 2 устройств. Оплата проходит напрямую через защищённую страницу ЮKassa — Telegram для покупки не нужен.',
              'Full access for 7 days on 2 devices. Payment opens directly through YooKassa secure checkout; Telegram is not required.'
            )
          : checking
            ? text(
                'Проверяем доступность предложения для вашего аккаунта.',
                'Checking offer availability for your account.'
              )
            : text(
                'Для продолжения выберите основной тариф или обновите статус аккаунта.',
                'Choose a regular plan or refresh your account status to continue.'
              );
    return {
      heading,
      description,
      offerTrial,
      checkoutEnabled,
      canPay,
      alreadyUsed,
      hasAccess,
      showCheckout: Boolean(canPay),
      payDisabled: !canPay || activating,
      payLabel: activating ? text('Создаём счёт…', 'Preparing payment…') : text('Оплатить 10 ₽', 'Pay 10 RUB'),
      showCheck: Boolean(offerTrial && checkoutEnabled),
      showPlans: true
    };
  }

  function subscriptionRemaining(subscription, now = Date.now()) {
    const seconds = subscription?.seconds_remaining;
    if (!Number.isFinite(seconds)) return null;
    if (seconds <= 0) return 0;
    const receivedAt = subscription._receivedAt;
    if (!Number.isFinite(receivedAt)) return seconds;
    return Math.max(0, seconds - Math.floor(Math.max(0, now - receivedAt) / 1000));
  }

  function subscriptionExpired(subscription, now = Date.now()) {
    return subscriptionRemaining(subscription, now) === 0;
  }

  root.ByMeVPNAccessPresentation = Object.freeze({
    homeNoPlan,
    trialPage,
    subscriptionRemaining,
    subscriptionExpired
  });
})(window);
