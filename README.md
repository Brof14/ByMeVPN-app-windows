# ByMeVPN for Windows

Windows-клиент ByMeVPN на Tauri 2, Rust и HTML/CSS/JavaScript.

**Версия исходников:** 0.0.16  
**Статус:** экспериментальная предварительная сборка. Защита от DNS/IP-утечек не подтверждена аппаратными испытаниями.

## Архитектура

Окно приложения запускается с asInvoker и не требует административных прав при обычной работе. Установщик запрашивает UAC для установки отдельной привилегированной службы ByMeVPNService.exe.

Служба владеет Xray, Wintun, системными маршрутами, DNS и WFP Kill Switch. Приложение передаёт ей типизированные команды через аутентифицированный локальный канал и отображает подтверждённое состояние. WebView не управляет маршрутами или WFP напрямую.

## Функциональность

- Подключение к VPN, автоматический выбор сервера и переключение узлов.
- Настройки DNS, прямой маршрутизации российских доменов и исключений приложений.
- Kill Switch на Windows Filtering Platform с проверкой установленных фильтров службой.
- Автоматическое переподключение после подтверждённого обрыва, если настройка включена. Повторные попытки используют задержки 1,5 / 3 / 6 / 12 / 20 секунд и ждут появления сетевого маршрута.
- GeoIP/GeoSite закреплены отдельно от Xray и проверяются по SHA-256 до запуска.

## Сборка и проверки

Требуется Windows 10/11 x64, Rust stable, Microsoft C++ Build Tools, Node.js 22 и WebView2 Runtime.

```powershell
node --check ui/app.js
node --test tests/*.test.mjs
cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check
cargo test --release --manifest-path src-tauri/Cargo.toml
cargo test --release --manifest-path service/Cargo.toml
```

Полная сборка установщика выполняется в Windows workflow. Для локальной сборки сначала запустите scripts/setup-runtime.ps1, затем используйте скрипты сборки службы и установщика.

## Выпуск

Публичный стабильный выпуск закрыт до выполнения production release gate (docs/PRODUCTION_RELEASE_GATE.md). Workflow создаёт только draft prereleases. Успешный CI подтверждает тесты кода и упаковки, но не реальное сетевое поведение на компьютере пользователя.

Обязательны испытания Windows 10/11: IPv4/IPv6, DNS, Wi-Fi/Ethernet, смена сети, сон/пробуждение, WFP Kill Switch, повторные подключения, 100 циклов и 24-часовой тест. Цели производительности из release gate ещё не являются измеренными результатами.

## Документация

- Архитектура: docs/ARCHITECTURE.md
- Сопоставление Android и Windows: docs/ANDROID_WINDOWS_PARITY_2026-12-30.md
- Production release gate: docs/PRODUCTION_RELEASE_GATE.md
- Политика безопасности: SECURITY.md

Сообщения об уязвимостях направляйте на support@bymevpn.space. Не публикуйте токены, ключи, URL подписки или персональные данные.
