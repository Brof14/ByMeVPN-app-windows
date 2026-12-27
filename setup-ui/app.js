// The installer window follows the native steps; it never invents progress.
const invoke = window.__TAURI__?.core?.invoke;
const listen = window.__TAURI__?.event?.listen;

const elements = {
  heading: document.getElementById('heading'),
  eyebrow: document.getElementById('eyebrow'),
  stage: document.getElementById('stage'),
  track: document.getElementById('track'),
  bar: document.getElementById('bar'),
  sheen: document.getElementById('sheen'),
  percent: document.getElementById('percent'),
  note: document.getElementById('note'),
  steps: document.getElementById('steps'),
  error: document.getElementById('error'),
  actions: document.getElementById('actions'),
  close: document.getElementById('close'),
  done: document.getElementById('done'),
};

const order = ['files', 'service', 'shortcuts', 'starting', 'done'];
const stepOf = {
  files: 'files',
  service: 'service',
  shortcuts: 'shortcuts',
  register: 'shortcuts',
  starting: 'starting',
  done: 'starting',
};

function render(progress) {
  if (!progress) return;
  const mode = progress.mode === 'uninstall' ? 'uninstall' : 'install';
  const failed = progress.failed === true;
  const done = progress.done === true;
  const percent = Math.max(0, Math.min(100, Number(progress.percent) || 0));

  elements.eyebrow.textContent = mode === 'uninstall' ? 'Удаление' : 'Установка';
  elements.heading.textContent = failed
    ? (mode === 'uninstall' ? 'Не удалось удалить' : 'Установка не завершилась')
    : done
      ? (mode === 'uninstall' ? 'ByMeVPN удалён' : 'ByMeVPN установлен')
      : (mode === 'uninstall' ? 'Удаляем ByMeVPN' : 'Устанавливаем ByMeVPN');

  if (progress.ru) elements.stage.textContent = String(progress.ru);

  elements.bar.style.width = `${percent}%`;
  elements.track.setAttribute('aria-valuenow', String(percent));
  elements.percent.textContent = `${percent}%`;

  const current = stepOf[String(progress.stage || '')] || '';
  const position = order.indexOf(current);
  elements.steps.querySelectorAll('li').forEach(item => {
    const index = order.indexOf(item.dataset.step);
    item.classList.toggle('is-active', !done && !failed && item.dataset.step === current);
    item.classList.toggle('is-past', done || (position > index && index >= 0 && !failed));
  });

  elements.track.classList.toggle('is-done', done && !failed);
  elements.track.classList.toggle('is-failed', failed);
  elements.track.classList.toggle('is-indeterminate', !done && !failed && percent < 5);
  elements.sheen.classList.toggle('hidden', done || failed);

  elements.note.textContent = done
    ? 'Окно закроется само.'
    : failed
      ? 'Приложение можно закрыть.'
      : 'Ничего нажимать не нужно.';
  if (done && mode === 'install') elements.note.textContent = 'ByMeVPN сейчас откроется.';

  elements.error.classList.toggle('hidden', !failed);
  if (failed) {
    elements.error.textContent = progress.message || 'Установка не завершилась. Запустите установщик ещё раз.';
  }

  elements.actions.classList.toggle('hidden', !done);
  elements.close.disabled = !done;
  elements.done.textContent = mode === 'uninstall' ? 'Закрыть' : 'Закрыть';
}

async function start() {
  if (typeof invoke !== 'function') {
    elements.stage.textContent = 'Установщик запущен без системного окна.';
    return;
  }
  try {
    render(await invoke('setup_state'));
  } catch (_) {
    // The first event below still paints the window.
  }
  if (typeof listen === 'function') {
    await listen('setup-progress', event => render(event?.payload));
  }
}

const close = () => {
  if (typeof invoke === 'function') void invoke('setup_close');
};
elements.close.addEventListener('click', close);
elements.done.addEventListener('click', close);

void start();
