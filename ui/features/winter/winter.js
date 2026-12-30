/* Seasonal decoration only. No account, VPN or payment logic belongs here. */
(function (root) {
  'use strict';

  let countdownTimer = null;
  let initialized = false;

  const crystals = ['❄', '✻', '❅', '❆', '❄', '•', '❄', '✻'];

  function winterCalendar(now) {
    const isNewYearDay = now.getMonth() === 0 && now.getDate() === 1;
    return {
      isNewYearDay,
      celebrationWindow: isNewYearDay && now.getHours() < 6
    };
  }

  function updateClock(translate, now = new Date()) {
    const doc = root.document;
    if (!doc) return;

    const text = typeof translate === 'function'
      ? translate
      : (ru => ru);
    const { isNewYearDay, celebrationWindow } = winterCalendar(now);
    const countdown = doc.getElementById('winter-countdown');
    const celebration = doc.getElementById('winter-celebration');
    const atmosphere = doc.getElementById('winter-atmosphere');

    atmosphere?.classList.toggle('active', isNewYearDay);
    if (isNewYearDay) {
      countdown?.classList.add('hidden');
      celebration?.classList.remove('hidden');
      const note = doc.getElementById('winter-celebration-note');
      if (note) {
        note.textContent = text(
          celebrationWindow
            ? 'Пусть этот год начнётся ярко.'
            : 'Спасибо, что вы с ByMeVPN.',
          celebrationWindow
            ? 'Let the year begin with a little magic.'
            : 'Thank you for being with ByMeVPN.'
        );
      }
      return;
    }

    celebration?.classList.add('hidden');
    countdown?.classList.remove('hidden');
    const next = new Date(now.getFullYear() + 1, 0, 1, 0, 0, 0, 0);
    const left = Math.max(0, next.getTime() - now.getTime());
    const pad = value => String(value).padStart(2, '0');
    const days = Math.floor(left / 86400000);
    const hours = Math.floor(left / 3600000) % 24;
    const minutes = Math.floor(left / 60000) % 60;

    const dayNode = doc.getElementById('winter-days');
    const hourNode = doc.getElementById('winter-hours');
    const minuteNode = doc.getElementById('winter-minutes');
    if (dayNode) dayNode.textContent = pad(days);
    if (hourNode) hourNode.textContent = pad(hours);
    if (minuteNode) minuteNode.textContent = pad(minutes);
  }

  function init(translate) {
    const doc = root.document;
    if (!doc) return;

    const snow = doc.getElementById('winter-snow');
    if (snow && !snow.childElementCount) {
      for (let i = 0; i < 14; i += 1) {
        const flake = doc.createElement('span');
        flake.className = 'winter-snowflake' + (i % 4 === 0 ? ' crystal' : '');
        flake.textContent = crystals[i % crystals.length];
        flake.style.left = `${(i * 37 + 13) % 100}%`;
        flake.style.fontSize = `${2 + (i * 5) % 6}px`;
        flake.style.opacity = String(0.28 + ((i * 11) % 48) / 100);
        flake.style.animationDuration = `${9 + (i * 7) % 17}s, ${6 + (i * 5) % 11}s`;
        flake.style.animationDelay = `${-((i * 19) % 26)}s, ${-((i * 13) % 14)}s`;
        flake.style.setProperty('--drift', `${-42 + (i * 23) % 84}px`);
        snow.appendChild(flake);
      }
    }

    if (!initialized) {
      const pause = () => {
        doc.documentElement?.classList.toggle('winter-paused', doc.hidden);
      };
      doc.addEventListener('visibilitychange', pause);
      initialized = true;
    }

    doc.documentElement?.classList.toggle('winter-paused', doc.hidden);
    updateClock(translate);
    if (countdownTimer === null) {
      countdownTimer = root.setInterval(() => updateClock(translate), 60_000);
    }
  }

  root.ByMeVPNWinter = Object.freeze({ init, updateClock, winterCalendar });
})(window);
