# UMSP — Universal Model Service Provider

[![CI](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml/badge.svg)](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.88+-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[Deutsch](README.de.md) | [English](README.md) | [Español](README.es.md) | [Français](README.fr.md) | [日本語](README.ja.md) | [한국어](README.ko.md) | [Português](README.pt.md) | Русский | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md)

Шлюз ИИ: **один бинарник, только loopback**. Отдаёт OpenAI Chat Completions, OpenAI
Responses и Anthropic Messages на одном порту, пересылает каждый запрос в upstream и
переводит между протоколами, когда бэкенд не умеет протокол вызывающего. Без интерфейса,
базы данных, Redis и Docker.

## Встроенные поставщики

`umsp vendor list` печатает каталог ниже. `provider add --vendor <id>` превращает поставщика
в независимый экземпляр provider: если добавить одного и того же поставщика дважды, получатся
`deepseek` и `deepseek-2`, у каждого свой ключ и OAuth-сессия.

<table>
  <thead>
    <tr><th width="180">Поставщик</th><th>Протоколы</th><th>Аутентификация</th><th>Примечания</th></tr>
  </thead>
  <tbody>
    <tr><td><img src="docs/assets/open-design.png" width="18" height="18" align="absmiddle" alt="OpenDesign">&nbsp;OpenDesign</td><td>Chat · Responses · Messages</td><td>API-ключ</td><td>Реселлер с OpenAI-совместимым API</td></tr>
    <tr><td><img src="docs/assets/deepseek.png" width="18" height="18" align="absmiddle" alt="DeepSeek">&nbsp;DeepSeek</td><td>Chat · Responses · Messages</td><td>API-ключ</td><td>Официальный API</td></tr>
    <tr><td><img src="docs/assets/grok.png" width="18" height="18" align="absmiddle" alt="Grok">&nbsp;Grok</td><td>Responses</td><td>OAuth (код устройства)</td><td>Подписка, экспериментально</td></tr>
    <tr><td><img src="docs/assets/chatgpt.png" width="18" height="18" align="absmiddle" alt="ChatGPT">&nbsp;ChatGPT</td><td>Responses</td><td>OAuth (PKCE)</td><td>Тариф ChatGPT</td></tr>
    <tr><td><img src="docs/assets/openai.png" width="18" height="18" align="absmiddle" alt="OpenAI">&nbsp;OpenAI</td><td>Chat · Responses</td><td>API-ключ</td><td>API-ключ Platform</td></tr>
    <tr><td><img src="docs/assets/anthropic.png" width="18" height="18" align="absmiddle" alt="Anthropic">&nbsp;Anthropic</td><td>Messages</td><td>API-ключ</td><td>Официальный Messages API</td></tr>
    <tr><td><img src="docs/assets/qwen-token-plan.png" width="18" height="18" align="absmiddle" alt="Qwen Token Plan">&nbsp;Qwen&nbsp;Token&nbsp;Plan</td><td>Chat · Responses · Messages</td><td>API-ключ</td><td>Консоль Token Plan</td></tr>
    <tr><td><img src="docs/assets/opencode-go.png" width="18" height="18" align="absmiddle" alt="OpenCode Go">&nbsp;OpenCode&nbsp;Go</td><td>Chat · Responses · Messages</td><td>API-ключ</td><td>Подписка, API квоты нет</td></tr>
    <tr><td><img src="docs/assets/command-code.png" width="18" height="18" align="absmiddle" alt="Command Code">&nbsp;Command&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API-ключ</td><td>Provider API (GOAT и выше)</td></tr>
    <tr><td><img src="docs/assets/openrouter.png" width="18" height="18" align="absmiddle" alt="OpenRouter">&nbsp;OpenRouter</td><td>Chat · Responses · Messages</td><td>API-ключ</td><td>Агрегатор</td></tr>
    <tr><td><img src="docs/assets/radius.png" width="18" height="18" align="absmiddle" alt="Radius">&nbsp;Radius</td><td>Нативный для Pi</td><td>API-ключ</td><td>Нативный шлюз Pi (pi-messages)</td></tr>
    <tr><td><img src="docs/assets/kimi-code.png" width="18" height="18" align="absmiddle" alt="Kimi Code">&nbsp;Kimi&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API-ключ</td><td>Подписка, API квоты</td></tr>
    <tr><td><img src="docs/assets/minimax.png" width="18" height="18" align="absmiddle" alt="MiniMax">&nbsp;MiniMax</td><td>Chat · Messages</td><td>API-ключ</td><td>Подписка, API квоты</td></tr>
    <tr><td><img src="docs/assets/stepfun.png" width="18" height="18" align="absmiddle" alt="StepFun">&nbsp;StepFun</td><td>Chat · Messages</td><td>API-ключ</td><td>Подписка, статические модели</td></tr>
    <tr><td><img src="docs/assets/mimo.png" width="18" height="18" align="absmiddle" alt="Xiaomi MiMo">&nbsp;Xiaomi&nbsp;MiMo</td><td>Chat · Responses · Messages</td><td>API-ключ</td><td>Подписка, API квоты</td></tr>
    <tr><td><img src="docs/assets/zhipu.png" width="18" height="18" align="absmiddle" alt="Zhipu GLM">&nbsp;Zhipu&nbsp;GLM</td><td>Chat · Responses · Messages</td><td>API-ключ</td><td>Подписка, API квоты</td></tr>
  </tbody>
</table>

Поставщик вне каталога добавляется через `provider add --base-url URL --protocols chat,responses`
и сохраняется как `vendor = "custom"`.

## Быстрый старт

### Установка

Пакет релиза (цепочка Rust на сервере не нужна):

```bash
tar -xzf umsp-<version>-x86_64-unknown-linux-musl.tar.gz
sha256sum -c umsp-<version>-x86_64-unknown-linux-musl.tar.gz.sha256
install -Dm755 umsp-<version>-x86_64-unknown-linux-musl/umsp ~/.local/bin/umsp
file ~/.local/bin/umsp                   # static-pie linked
```

Теги публикуют подписанные архивы; проверяйте их через [`umsp.pub`](umsp.pub) (minisign). Установка
остаётся за вами — у репозитория нет доступа к хосту. См.
[Установка релиза](docs/operations.md#installing-a-release).

### Сборка из исходников

```bash
sudo apt-get install -y musl-tools
rustup target add x86_64-unknown-linux-musl
git clone https://github.com/yilong-musk/umsp.git && cd umsp
./scripts/build-musl.sh                  # результат в dist/
```

### Запуск

```bash
umsp init                                # config.toml, env (0600), каталог состояния
$EDITOR ~/.config/umsp/env               # ключи upstream, например DEEPSEEK_API_KEY=...
umsp client add --name default           # ключ клиента печатается один раз (umsp_...)
umsp check --json                        # должно быть зелёным
umsp serve                               # печатает {"event":"ready",...}
```

`umsp init` пишет рабочую конфигурацию с OpenDesign и DeepSeek; добавляйте поставщиков через
`umsp provider add --vendor <id>`.

### Первый запрос

```bash
export UMSP_API_KEY=umsp_xxx
curl -s http://127.0.0.1:3460/v1/models -H "x-api-key: $UMSP_API_KEY" | jq

curl -s http://127.0.0.1:3460/v1/chat/completions \
  -H "x-api-key: $UMSP_API_KEY" -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"Reply with only: OK"}]}' | jq
```

`Authorization: Bearer ***` равнозначно `x-api-key`.

### Ключи клиента и лимиты

Каждый ключ может нести необязательные лимиты; не задано — значит без лимита. Они задаются в
`umsp client add` и меняются через `umsp client update <name>`:

- `--expires-in 30d` — после этого срока ключ отвергается (`--no-expiry` снимает срок).
- `--max-concurrency 1` — одновременно не больше N (1-9) вызовов модели (`--no-concurrency-limit`).
- `--budget-tokens 5000000` — пожизненный бюджет токенов (`--reset-usage` / `--no-budget`).

Ключи не привязаны к устройству или IP. Один ключ на устройство всё равно рекомендуется: это даёт
отзыв по устройству и более чистые цифры в `umsp usage by-client`.
Подробности: [docs/configuration.md](docs/configuration.md#client-limits).

## Конфигурация

`umsp init` пишет `~/.config/umsp/config.toml`. Поставщики, модели и клиенты
управляются из CLI; ручное редактирование нужно только для продвинутых полей.

- Ключи upstream лежат в `~/.config/umsp/env`, никогда в `config.toml`; `api_key_env` хранит
  только имя переменной.
- Приоритет: `--config` > `$UMSP_CONFIG` > `~/.config/umsp/config.toml`;
  `$UMSP_LISTEN`, `$UMSP_STATE_DIR`, `$UMSP_ENV_FILE` перекрывают отдельные пути.
- Вызывающие видят только логические id моделей. Шлюз читает список моделей каждого provider каждые
  12 часов, а `umsp catalog refresh` читает сразу. `allowed_models = ["*"]` (или
  пустой список) открывает клиенту весь каталог.

Минимальный `~/.config/umsp/config.toml`:

```toml
[server]
listen = "127.0.0.1:3460"
state_dir = "~/.local/share/umsp"

[[providers]]
id = "deepseek"
vendor = "deepseek"                       # встроенный каталог; конечные точки и quirks оттуда
base_url = "https://api.deepseek.com"
anthropic_base_url = "https://api.deepseek.com/anthropic"
api_key_env = "DEEPSEEK_API_KEY"          # только имя; значение живёт в env
protocols = ["chat", "responses", "messages"]
quirks = "deepseek"

[[models]]
id = "deepseek-v4.1-flash"                # вызывающий знает только этот логический id
aliases = ["deepseek-flash"]
context_length = 1048000
max_completion_tokens = 128000
capabilities = ["text", "vision", "tools", "reasoning"]
backends = [{ provider = "deepseek", upstream = "deepseek-flash" }]

[[clients]]
name = "hermes"
key_hash = "sha256:..."                   # пишет `umsp client add`
key_prefix = "umsp_ab12cd34"
allowed_models = ["*"]
```

Полная схема и справочник CLI: [docs/configuration.md](docs/configuration.md).

## Частые команды

```bash
umsp provider list|add|remove|test      # экземпляры upstream; add берёт встроенный каталог
umsp login|logout <provider>            # сессии OAuth (Grok, ChatGPT)
umsp model list|add|remove              # логические модели и псевдонимы
umsp model backend add|remove           # прицепить или снять бэкенд
umsp client list|add|remove|rotate      # ключи клиента и лимиты
umsp env list|set|unset                 # ключи upstream, маскируются
umsp usage summary|by-model|by-client|by-provider|prune
umsp usage history                     # итоги за всё время из почасового архива
umsp doctor [--online]                  # диагностика; --online тратит несколько токенов
```

Каждая подкоманда поддерживает `--json`.

## Конечные точки HTTP

| Метод | Путь | Auth | Назначение |
|---|---|---|---|
| GET | `/healthz` | Нет | Состояние, размыкатель, свежее использование |
| GET | `/metrics` | Нет | Текст Prometheus, только loopback |
| GET | `/v1/models` | Да | Реестр логических моделей |
| POST | `/v1/chat/completions` | Да | Chat Completions, поток и без потока |
| POST | `/v1/responses` | Да | Responses, поток и без потока |
| POST | `/v1/messages` | Да | Anthropic Messages, поток и без потока |
| POST | `/v1/messages/count_tokens` | Да | Проксируется там, где бэкенд это умеет |
| HEAD | `/api/hello` | Нет | Прогрев соединения Claude Code |

## Подписки

Grok и ChatGPT используют сессии OAuth вместо ключей API; каждый id provider получает свой
файл сессии.

```bash
umsp provider add --vendor grok && umsp login grok
umsp provider add --vendor chatgpt && umsp login chatgpt
```

Проверьте результат входа в ChatGPT в терминале. Для старых сеансов используйте `umsp login chatgpt --bind-legacy` только по запросу и только с исходной учётной записью.

Grok — это интеграция подписки через CLI-прокси, а не официальный API: она может сломаться без
предупреждения и может нарушать условия обслуживания xAI, вплоть до блокировки аккаунта. Используйте
её только с аккаунтом, которым готовы рискнуть. ChatGPT использует Sign in with ChatGPT (PKCE на
`127.0.0.1`). Подробности: [docs/model-routing.md](docs/model-routing.md).

## Документация

| Документ | Содержание |
|---|---|
| [docs/configuration.md](docs/configuration.md) | Схема конфига, справочник CLI, сценарии provider/model/client |
| [docs/operations.md](docs/operations.md) | Конечные точки, метрики, журнал, коды выхода, systemd, диагностика |
| [docs/protocols.md](docs/protocols.md) | Quirks каждого upstream, переключение, прозрачность, SSE, Responses, Messages |
| [docs/model-routing.md](docs/model-routing.md) | Логические модели, бэкенды, классы ёмкости, закрепление, квота Grok |
| [docs/protocol-matrix.md](docs/protocol-matrix.md) | Матрица перевода между протоколами и поля с потерей |
| [docs/quirks.md](docs/quirks.md) | Каталог quirks upstream |
| [CONTRIBUTING.md](CONTRIBUTING.md) / [SECURITY.md](SECURITY.md) | Правила разработки / сообщение об уязвимостях |

## Разработка

```bash
make check          # fmt + clippy -D warnings + тесты + проверка «только английский»
./scripts/build-musl.sh
```

Текст репозитория только на английском (`AGENTS.md`); локализованные копии этой страницы лежат в
`README.<tag>.md`.

## License

[MIT](LICENSE) © 2026 YiLongMusk
