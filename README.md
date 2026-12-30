# ByMeVPN for Windows

Windows-клиент ByMeVPN. Технологии: **Tauri 2, Rust, WebView2, HTML/CSS/JavaScript**.

**Исходная версия приложения:** `0.0.16`  
**Android baseline:** `Brof14/ByMeVPN-app`, `0.0.28` (30 декабря 2026 г.)  
**Статус:** экспериментальная preview-сборка. Публичный production-релиз запрещён до выполнения [release gate](docs/PRODUCTION_RELEASE_GATE.md).

## Архитектура

- Окно Tauri работает от обычной учётной записи Windows (`asInvoker`).
- Установленная привилегированная служба `ByMeVPNService.exe` владеет Xray, Wintun, системными маршрутами, DNS и Windows Filtering Platform.
- Окно передаёт типизированные команды через аутентифицированный локальный named pipe. Оно не запускает Xray, не создаёт системные маршруты и не принимает произвольную конфигурацию Xray.
- Xray, Wintun, GeoIP и GeoSite проверяются до использования. Routing data закреплена по SHA-256 на том же неизменяемом выпуске, что и Android.
- Подключение подтверждается проверками службы, адаптера, маршрутов и трафика. Неуспешная проверка не должна превращаться в фиктивный статус «Защищено».

## Android parity

Android является источником истины для общих продуктовых правил: подписки, тарифов, состояний аккаунта, маршрутизации, языков и дизайн-токенов. Windows использует адаптированную desktop-компоновку, а не мобильный экран, растянутый на монитор.

В текущей ветке выравниваются:
- палитра, типографика, базовые поверхности и общие UI-токены;
- прямые маршруты российских доменов и финансовых сервисов;
- версия и SHA-256 GeoIP/GeoSite;
- Kill Switch lifecycle и сохранение пользовательского выбора;
- автопереподключение после подтверждённого обрыва, включая скрытое окно и отмену ручным действием.

## Безопасность и ограничения

- GUI работает без постоянных прав администратора; установка привилегированной службы требует UAC.
- Kill Switch использует WFP и подтверждение набора фильтров службой. Аппаратное поведение при отключении сети, сне/пробуждении, аварийном завершении и удалении всё ещё требует реальной приёмки.
- Подпись Authenticode включается только при наличии доверенного PFX в GitHub Secrets: workflow подписывает GUI и службу до упаковки, затем полный установщик после добавления payload. Без сертификата сборка остаётся неподписанной; SHA-256 не заменяет подпись издателя. Не отключайте SmartScreen или Defender.
- Реальные DNS/IPv4/IPv6 утечки, совместимость протоколов на физической сети, 100 циклов, 24-часовой soak и производительность на эталонном ПК ещё не подтверждены. Зелёный CI не доказывает безопасность рабочего VPN.
- До прохождения аппаратной приёмки и подписи релизный workflow формирует только draft prerelease.

## Разработка

Требования: Windows 10/11 x64, WebView2 Runtime, Rust stable/MSVC, Node.js 22+ и PowerShell 7.

Проверки:

```powershell
node --check ui/app.js
node --test tests/*.test.mjs
cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check
cargo test --release --manifest-path src-tauri/Cargo.toml
cargo fmt --all --manifest-path service/Cargo.toml -- --check
cargo test --release --manifest-path service/Cargo.toml
```

Сборка Windows:

```powershell
./scripts/setup-runtime.ps1
./scripts/build-service.ps1
npx --yes @tauri-apps/cli@2 build --no-bundle
./scripts/build-setup.ps1
./scripts/smoke-setup.ps1
./scripts/package-installers.ps1
```

Для установки проверьте `SHA256SUMS.txt`. Не используйте отдельный `ByMeVPN.exe` как portable-файл: ему требуются runtime-компоненты и служба из полного установочного комплекта.

## Публикация

По умолчанию release workflow создаёт **draft prerelease**. Перевести его в публичный стабильный выпуск можно только после:
1. прохождения [Production Release Gate](docs/PRODUCTION_RELEASE_GATE.md) с приложенными результатами;
2. проверки [Release Acceptance Matrix](docs/RELEASE_ACCEPTANCE_MATRIX.md);
3. настройки доверенного сертификата Authenticode;
4. явного разрешения release owner через repository variable `BYMEVPN_WINDOWS_RELEASE_APPROVED=true`.

Подробности угроз, известных ограничений и порядка сообщения об уязвимости — в [SECURITY.md](SECURITY.md).
