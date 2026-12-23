<p align="center"><img width="108" src="docs/assets/freedive.png" alt="FreeDive"></p>

# FreeDive

Управление компьютером голосом и текстом. FreeDive видит экран, выполняет действия мышью и клавиатурой и показывает панель управления поверх рабочего стола. Ядро написано на Rust. Через MCP экран и ввод доступны [Freehand Rust](https://github.com/yopta-labs/freehand-rust).

[Скачать для Mac с Apple Silicon](https://github.com/yopta-labs/freedive/releases/download/v0.1.0/FreeDive-0.1.0-arm64.dmg) · [Все сборки](https://github.com/yopta-labs/freedive/releases) · [Подключение к Freehand](docs/freehand.md) · [Замеры задержки](docs/benchmarks.md)

<p align="center"><img width="564" src="docs/assets/macos.png" alt="В окне FreeDive можно запустить службу, подключить Freehand и измерить время реакции"></p>

## Первый запуск на Mac

1. Откройте DMG, перенесите **FreeDive** в «Программы» и запустите оттуда. У первой сборки локальная подпись ad-hoc, без нотариального заверения Apple. [Установка и разрешения](docs/macos.md).
2. Нажмите **Измерить**. Тест найдёт 20 целей на виртуальном дисплее. Для этого не нужны модель, доступ к экрану или микрофон.
3. Для работы с Freehand закройте личные окна, нажмите **Подключить** и **Запустить**. Перезапустите Freehand. Перед первой командой проверьте доступ к записи экрана, универсальному доступу и мониторингу ввода.
4. Для проверки попросите Freehand «Через FreeDive опиши активное окно. Только наблюдай, ничего не нажимай».

**Остановка** доступна по двойному нажатию Esc. Закрытие окна оставляет службу в фоне. Чтобы прекратить доступ клиентов, остановите службу в окне FreeDive или выполните `freedive daemon stop`.

## Через терминал

В DMG уже есть CLI. После установки добавьте его в текущий сеанс терминала.

```sh
export PATH="/Applications/FreeDive.app/Contents/MacOS:$PATH"
freedive latency --samples 50
freedive connect freehand
freedive daemon start
freehand mcp tools freedive
freehand mcp call freedive session_status '{}'
```

Если служба запущена из приложения, пропустите `daemon start`. Бесплатный локальный тест работает без ключа. Для выполнения команд на естественном языке через Freehand используется его настроенная модель.

## Самостоятельная работа

Запустите `freedive ui`, настройте модель и выберите режим. Для живой речи и изображения нужен провайдер с соответствующими возможностями. Команда `freedive run` запускает сеанс. Если служба уже работает, клиент подключится к ней. После изменения настроек перезапустите службу.

| Задача | Команда |
| --- | --- |
| Работа с экраном без микрофона в отдельном сеансе | `freedive run --text-only` |
| Разговор без доступа к экрану и вводу | `freedive run --text-only --headless --no-desktop` |
| Проверка регистрации без изменения настроек | `freedive connect freehand --check --json` |
| Удаление записи этой копии | `freedive disconnect freehand` |
| Проверка состояния службы | `freedive daemon status --json` |

Запросы к провайдерам могут содержать текст, кадры, сведения об окнах и звук. `--headless` скрывает панель, захват остаётся возможным. Учитывайте [границы доступа и передачи данных](SECURITY.md).

## Быстродействие

Виртуальный тест на MacBook Pro с M1 Pro занял **95 мс** по медиане против 301 мс у исходной версии DeskDive. В обоих случаях цель найдена 50 раз из 50. При одинаковом режиме `fast` медианы составили 95 и 121 мс.

Отдельный тест через Freehand 0.0.5 занял **145 мс** по медиане и **151 мс** на p95. В 20 попытках Freehand получил JPEG виртуального экрана, тест определил координаты по пикселям, и Freehand вернул ответ об исполненном клике. Задержка модели и реальный захват экрана в эти числа не входят. [Методика и границы сравнения](docs/benchmarks.md).

- По умолчанию используется `fast`. В настройках доступны также `standard` и `calm`.
- При уменьшении кадров применяются векторные инструкции процессора. Если кадр и сведения об окне и дисплеях совпадают, проверка прогресса пропускает повторный анализ изображения.
- После действия кадр для продолжения получает приоритет с сохранением лимита частоты получателя.
- Freehand использует одну работающую службу. Новый вызов MCP не открывает дополнительный сеанс управления.

## Сборка

```sh
git clone https://github.com/yopta-labs/freedive.git
cd freedive
cargo build --release --locked
./target/release/freedive latency
```

Для сборки macOS нужны Xcode Command Line Tools и SDK macOS 14 или новее. `./scripts/package-macos.sh` создаёт DMG, архив CLI и файл SHA-256 в `target/dist`. Для Linux доступны X11 и экспериментальная сборка `--features wayland`. На Windows используйте `target\release\freedive.exe`. Готовые файлы для каждой платформы перечислены в [релизе](https://github.com/yopta-labs/freedive/releases/latest).

## Справка

[Настройки](docs/configuration.md) · [Голосовые сеансы](docs/realtime.md) · [Архитектура](docs/architecture.md) · [MCP и IPC](docs/host-protocol.md) · [Linux](docs/wayland.md) · [Windows](docs/windows.md) · [Как помочь проекту](CONTRIBUTING.md)

FreeDive основан на [DeskDive, ревизия 0baa3fe](https://github.com/lymvista/DeskDive/tree/0baa3fe55e14b1707b11973ef3cca96ea41c6b5a). История изменений и авторство сохранены. Лицензии [MIT](LICENSE-MIT) или [Apache 2.0](LICENSE-APACHE) на выбор. [Сведения о заимствованиях](NOTICE).
