# Архитектура ByMeVPN для Windows

Текущая реализация: Tauri 2, Rust backend, WebView frontend и отдельная Windows-служба. Документ описывает фактические границы компонентов, а не целевую архитектуру, которая ещё не реализована полностью.

## Процессы и привилегии

| Компонент | Ответственность | Привилегии |
| --- | --- | --- |
| ByMeVPN.exe | UI, API, аккаунт, настройки и координация VPN lifecycle | Обычный пользователь (asInvoker) |
| ByMeVPNService.exe | Xray, Wintun, маршруты, DNS, WFP Kill Switch и восстановление сети | Отдельная установленная привилегированная служба |
| Xray | Формирование VPN-трафика из конфигурации, подготовленной службой | Запускается службой в контролируемом процессе |

Приложение не должно самостоятельно создавать Wintun-адаптер, менять системные маршруты, DNS или WFP. Эти действия остаются за службой.

## Основные модули

### UI

- ui/index.html — экраны, модальные окна и порядок подключения desktop-контроллеров.
- ui/app.js — application orchestrator: маршрутизация экранов, DOM rendering, native IPC и координация пользовательских сценариев. Файл остаётся крупным, но UI уже имеет отдельные feature controllers.
- ui/core/bridge.js — единственная граница WebView ↔ Tauri IPC; имитация VPN/API state вне native runtime запрещена.
- ui/core/state.js — единый state store с отдельными областями состояния аккаунта, VPN, подписки и UI.
- ui/core/i18n.js — RU/EN/system локализация и строки интерфейса.
- ui/features/access/presentation.js и account/snapshot-controller.js — представление доступа и согласованное обновление снимка аккаунта.
- ui/features/billing/presentation.js — точные Android V2 SKU metadata, RU/EN view models автопродления, цены за 30 дней и состояния каталога тарифов; без DOM и Tauri calls.
- ui/features/access/presentation.js — home/trial access presentation и чистый расчёт remaining seconds/expiry; таймеры и обновления account snapshot остаются в app orchestrator.
- ui/features/protection/controller.js и settings/controller.js — Kill Switch/WFP presentation и сохранение пользовательских настроек.
- ui/features/catalog/controller.js — authenticated server catalog, safe local cache, bounded retry, exact Android V2 pricing catalog и device-scoped price matrix.
- ui/features/servers/latency-presentation.js, servers/presentation.js, servers/selection.js и servers/list-controller.js — отображение RTT, протокола/транспорта, безопасных подписей, выбор профилей, список серверов, смена активного сервера и automatic failover.
- ui/features/vpn/health-controller.js и auto-reconnect.js — наблюдение за состоянием туннеля и ограниченная Android-совместимая политика повторного подключения.
- ui/features/winter/winter.js — отдельный сезонный слой, не участвующий в VPN lifecycle.
- ui/features/update/controller.js — in-app update state, проверка версии, native progress events, handoff и отображение подтверждённого результата установки.
- ui/features/split-tunnel/controller.js — каталог установленных EXE, фильтрация/рендеринг исключений, сериализованное сохранение настроек и восстановление сети после применения split tunneling.
- ui/styles/tokens.css — Android-aligned design tokens; styles.css, mobile-parity.css и desktop-layout.css используют их для общей композиции и адаптации desktop.

### Tauri / Rust

- src-tauri/src/main.rs — запуск приложения, регистрация Tauri-команд, tray и native watchdog.
- src-tauri/src/service.rs — общий API transport/session state, типы аккаунта, состояние приложения и фасад команд; предметные реализации вынесены в дочерние модули.
- src-tauri/src/service/auth.rs — вход, Telegram/Google/email, восстановление сессии, удаление аккаунта и согласованный snapshot профиля.
- src-tauri/src/service/catalog.rs — серверный каталог, RTT, тарифные планы, пробный доступ и устройства.
- src-tauri/src/service/billing.rs — счета, подписки, автопродление, пробный период и пакеты белых списков.
- src-tauri/src/service/tunnel.rs — запуск/остановка, проверка и восстановление VPN-туннеля, обработка смены сети и health report.
- src-tauri/src/service/settings_store.rs — чтение и типизированное сохранение настроек; чистые defaults/validation находятся в src-tauri/src/settings.rs.
- src-tauri/src/service/desktop.rs — автозапуск, окна, внешние ссылки и поддержка.
- src-tauri/src/service/tests.rs — unit tests командного слоя; профиль аккаунта кэшируется через service/profile_cache.rs.
- src-tauri/src/settings.rs — типизированные значения по умолчанию и валидация пользовательских настроек; модуль не зависит от Tauri runtime.
- src-tauri/src/protection.rs — typed client для защищённой службы, включая Kill Switch.
- src-tauri/src/net_watch.rs — read-only наблюдение за публичным маршрутом и команда best-effort проверки маршрута.
- src-tauri/src/tun_health.rs — диагностика маршрутов, DNS и состояния TUN.
- src-tauri/src/updater.rs — проверка и установка in-app обновлений.
- src-tauri/src/window_layout.rs — геометрия окна и учёт DPI.

### Windows-служба

- service/src/protocol.rs и service/src/ipc/ — ограниченный типизированный IPC.
- service/src/runtime.rs — исполнение команд службы.
- service/src/tunnel/engine.rs — запуск, проверка и остановка VPN engine.
- service/src/tunnel/config.rs — production-код генерации и валидации Xray-конфигурации, DNS, RU/LAN и split-tunneling rules; большой набор fixtures и regression cases вынесен в service/src/tunnel/config/tests.rs.
- service/src/tunnel/pins.rs — SHA-256 pins Xray, Wintun, GeoIP и GeoSite.
- service/src/tunnel/integrity.rs — проверка бинарных компонентов и routing databases.
- service/src/killswitch/ и service/src/wfp.rs — план фильтров и WFP operations.
- service/src/netcfg.rs — управление принадлежащими ByMeVPN маршрутами и DNS.

## Состояние и lifecycle

### Подключение

1. UI запрашивает соединение через Tauri.
2. Native слой проверяет подписку и серверную сессию, готовит типизированное описание туннеля.
3. Служба независимо проверяет runtime-компоненты и генерирует Xray config.
4. Если включена настройка Kill Switch, служба устанавливает и проверяет WFP-фильтры до запуска трафика.
5. Служба запускает Xray, проверяет адаптер, маршруты и доступность туннеля.
6. UI показывает подключение только на основании результата службы и проверок состояния.

### Kill Switch

Сохранённая настройка killSwitch — пользовательское предпочтение для следующих подключений. Фактическое состояние WFP всегда читается у службы. Значение Active допустимо только после проверки реальных фильтров; если VPN отключён, UI может показывать «Включится при следующем подключении», но не должен называть защиту активной.

### Автопереподключение

- Native watchdog наблюдает за состоянием активного туннеля и физического сетевого пути; он не создаёт новую пользовательскую VPN-сессию самостоятельно.
- После подтверждённой потери туннеля UI health-controller запускает ui/features/vpn/auto-reconnect.js, только если настройка включена и аккаунт имеет активный доступ.
- Перед попыткой модуль проверяет, существует ли публичный IPv4-маршрут по GetBestInterface. Это best-effort проверка маршрута, а не доказательство доступности DNS или интернета; без маршрута модуль ждёт, не расходуя попытку.
- Задержки совпадают с Android ReconnectPolicy.RETRY_BACKOFF_MS: 1,5 / 3 / 6 / 12 / 20 секунд; последняя задержка повторяется до успеха или отмены.
- Отключение настройки, ручное действие пользователя и смена сессии отменяют запланированные попытки.

### Routing data

RU direct list объединяет существующие Windows-исключения с актуальными Android-доменами, включая российские финансовые сервисы. GeoIP и GeoSite скачиваются из Loyalsoldier release 202612290344, проверяются по независимым SHA-256 pins и затем повторно сверяются службой до запуска. Точные значения находятся в service/src/tunnel/pins.rs.

## Release gate

CI должен подтверждать синтаксис, тесты, сборку, WFP/IPC self-tests и smoke установщика. Это не доказывает отсутствие DNS/IP-утечек на физической Windows-машине. Публичный stable release запрещён до выполнения production release gate (docs/PRODUCTION_RELEASE_GATE.md); tag workflow создаёт только draft prerelease.

## Известная архитектурная работа

- ui/app.js остаётся крупным orchestrator; feature controllers вынесены, но auth/commerce/VPN lifecycle не декомпозированы полностью на независимые feature entrypoints.
- src-tauri/src/service.rs сохраняет общие API/session primitives и command exports; доменные реализации разделены на auth, catalog, billing, tunnel, settings_store и desktop. Его общую инфраструктуру следует держать компактной и покрывать интеграционными контрактами.
- service/src/tunnel/config.rs содержит несколько связанных частей генерации конфигурации и должен быть разделён после фиксации fixture-тестов.
- Единый shared source design tokens для Kotlin и CSS пока не генерируется автоматически: текущие значения синхронизированы и защищены contract test, но это не полноценная генерация из одного файла.
- Полная UI-приёмка по эталонным скриншотам, DPI и аппаратным тестам ещё не выполнена.
