# UMSP — Universal Model Service Provider

[![CI](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml/badge.svg)](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.88+-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Deutsch | [English](README.md) | [Español](README.es.md) | [Français](README.fr.md) | [日本語](README.ja.md) | [한국어](README.ko.md) | [Português](README.pt.md) | [Русский](README.ru.md) | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md)

Ein KI-Gateway als **ein Binary, nur Loopback**. Es bietet OpenAI Chat Completions, OpenAI
Responses und Anthropic Messages auf einem Port, leitet jede Anfrage an einen Upstream weiter
und übersetzt zwischen den Protokollen, wenn das Backend das Protokoll des Aufrufers nicht
spricht. Keine Oberfläche, keine Datenbank, kein Redis, kein Docker.

## Eingebaute Anbieter

`umsp vendor list` gibt den Katalog unten aus. `provider add --vendor <id>` macht aus einem
Anbieter eine eigenständige Provider-Instanz: derselbe Anbieter zweimal hinzugefügt ergibt
`deepseek` und `deepseek-2`, jeweils mit eigenem Schlüssel und eigener OAuth-Sitzung.

<table>
  <thead>
    <tr><th width="180">Anbieter</th><th>Protokolle</th><th>Auth</th><th>Hinweise</th></tr>
  </thead>
  <tbody>
    <tr><td><img src="docs/assets/open-design.png" width="18" height="18" align="absmiddle" alt="OpenDesign">&nbsp;OpenDesign</td><td>Chat · Responses · Messages</td><td>API-Schlüssel</td><td>OpenAI-kompatibler Reseller</td></tr>
    <tr><td><img src="docs/assets/deepseek.png" width="18" height="18" align="absmiddle" alt="DeepSeek">&nbsp;DeepSeek</td><td>Chat · Responses · Messages</td><td>API-Schlüssel</td><td>Offizielle API</td></tr>
    <tr><td><img src="docs/assets/grok.png" width="18" height="18" align="absmiddle" alt="Grok">&nbsp;Grok</td><td>Responses</td><td>OAuth (Gerätecode)</td><td>Abo, experimentell</td></tr>
    <tr><td><img src="docs/assets/chatgpt.png" width="18" height="18" align="absmiddle" alt="ChatGPT">&nbsp;ChatGPT</td><td>Responses</td><td>OAuth (PKCE)</td><td>ChatGPT-Tarif</td></tr>
    <tr><td><img src="docs/assets/openai.png" width="18" height="18" align="absmiddle" alt="OpenAI">&nbsp;OpenAI</td><td>Chat · Responses</td><td>API-Schlüssel</td><td>Platform-API-Schlüssel</td></tr>
    <tr><td><img src="docs/assets/anthropic.png" width="18" height="18" align="absmiddle" alt="Anthropic">&nbsp;Anthropic</td><td>Messages</td><td>API-Schlüssel</td><td>Offizielle Messages-API</td></tr>
    <tr><td><img src="docs/assets/qwen-token-plan.png" width="18" height="18" align="absmiddle" alt="Qwen Token Plan">&nbsp;Qwen&nbsp;Token&nbsp;Plan</td><td>Chat · Responses · Messages</td><td>API-Schlüssel</td><td>Token-Plan-Konsole</td></tr>
    <tr><td><img src="docs/assets/opencode-go.png" width="18" height="18" align="absmiddle" alt="OpenCode Go">&nbsp;OpenCode&nbsp;Go</td><td>Chat · Responses · Messages</td><td>API-Schlüssel</td><td>Abo, keine Kontingent-API</td></tr>
    <tr><td><img src="docs/assets/command-code.png" width="18" height="18" align="absmiddle" alt="Command Code">&nbsp;Command&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API-Schlüssel</td><td>Provider-API (ab GOAT)</td></tr>
    <tr><td><img src="docs/assets/openrouter.png" width="18" height="18" align="absmiddle" alt="OpenRouter">&nbsp;OpenRouter</td><td>Chat · Responses · Messages</td><td>API-Schlüssel</td><td>Aggregator</td></tr>
    <tr><td><img src="docs/assets/radius.png" width="18" height="18" align="absmiddle" alt="Radius">&nbsp;Radius</td><td>Pi-nativ</td><td>API-Schlüssel</td><td>Pi-natives Gateway (pi-messages)</td></tr>
    <tr><td><img src="docs/assets/kimi-code.png" width="18" height="18" align="absmiddle" alt="Kimi Code">&nbsp;Kimi&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API-Schlüssel</td><td>Abo, Quota-API</td></tr>
    <tr><td><img src="docs/assets/minimax.png" width="18" height="18" align="absmiddle" alt="MiniMax">&nbsp;MiniMax</td><td>Chat · Messages</td><td>API-Schlüssel</td><td>Abo, Quota-API</td></tr>
    <tr><td><img src="docs/assets/stepfun.png" width="18" height="18" align="absmiddle" alt="StepFun">&nbsp;StepFun</td><td>Chat · Messages</td><td>API-Schlüssel</td><td>Abo, statische Modelle</td></tr>
    <tr><td><img src="docs/assets/mimo.png" width="18" height="18" align="absmiddle" alt="Xiaomi MiMo">&nbsp;Xiaomi&nbsp;MiMo</td><td>Chat · Responses · Messages</td><td>API-Schlüssel</td><td>Abo, Quota-API</td></tr>
    <tr><td><img src="docs/assets/zhipu.png" width="18" height="18" align="absmiddle" alt="Zhipu GLM">&nbsp;Zhipu&nbsp;GLM</td><td>Chat · Responses · Messages</td><td>API-Schlüssel</td><td>Abo, Quota-API</td></tr>
  </tbody>
</table>

Ein Provider außerhalb des Katalogs wird mit `provider add --base-url URL --protocols chat,responses`
hinzugefügt und als `vendor = "custom"` gespeichert.

## Schnellstart

### Installation

Release-Paket (keine Rust-Toolchain auf dem Server):

```bash
tar -xzf umsp-<version>-x86_64-unknown-linux-musl.tar.gz
sha256sum -c umsp-<version>-x86_64-unknown-linux-musl.tar.gz.sha256
install -Dm755 umsp-<version>-x86_64-unknown-linux-musl/umsp ~/.local/bin/umsp
file ~/.local/bin/umsp                   # statisch gelinkt (static-pie)
```

Tags veröffentlichen signierte Archive; prüfen Sie sie mit [`umsp.pub`](umsp.pub) (minisign).
Das Installieren übernehmen Sie selbst — das Repository hat keinen Host-Zugriff. Siehe
[Ein Release installieren](docs/operations.md#installing-a-release).

### Aus dem Quelltext bauen

```bash
sudo apt-get install -y musl-tools
rustup target add x86_64-unknown-linux-musl
git clone https://github.com/yilong-musk/umsp.git && cd umsp
./scripts/build-musl.sh                  # Ausgabe in dist/
```

### Starten

```bash
umsp init                                # config.toml, env (0600), Zustandsverzeichnis
$EDITOR ~/.config/umsp/env               # Upstream-Schlüssel hinzufügen, z. B. DEEPSEEK_API_KEY=...
umsp client add --name default           # gibt den Client-Schlüssel einmal aus (umsp_...)
umsp check --json                        # muss grün sein
umsp serve                               # gibt {"event":"ready",...} aus
```

`umsp init` schreibt eine funktionierende Konfiguration mit OpenDesign und DeepSeek; weitere
Anbieter fügen Sie mit `umsp provider add --vendor <id>` hinzu.

### Erste Anfrage

```bash
export UMSP_API_KEY=umsp_xxx
curl -s http://127.0.0.1:3460/v1/models -H "x-api-key: $UMSP_API_KEY" | jq

curl -s http://127.0.0.1:3460/v1/chat/completions \
  -H "x-api-key: $UMSP_API_KEY" -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"Reply with only: OK"}]}' | jq
```

`Authorization: Bearer ***` ist gleichwertig mit `x-api-key`.

### Client-Schlüssel und Grenzen

Jeder Schlüssel kann optionale Grenzen tragen; ungesetzt heißt unbegrenzt. Setzen Sie sie bei
`umsp client add` und ändern Sie sie mit `umsp client update <name>`:

- `--expires-in 30d` — danach wird der Schlüssel abgelehnt (`--no-expiry` entfernt die Grenze).
- `--max-concurrency 1` — höchstens N (1-9) Modellaufrufe gleichzeitig (`--no-concurrency-limit`).
- `--budget-tokens 5000000` — Token-Budget auf Lebenszeit (`--reset-usage` / `--no-budget`).

Schlüssel sind nicht an ein Gerät oder eine IP gebunden. Ein Schlüssel je Gerät ist dennoch
empfehlenswert: er erlaubt Widerruf je Gerät und sauberere Zahlen in `umsp usage by-client`.
Einzelheiten: [docs/configuration.md](docs/configuration.md#client-limits).

## Konfiguration

`umsp init` schreibt `~/.config/umsp/config.toml`. Provider, Modelle und Clients werden über die
CLI verwaltet; manuelles Bearbeiten ist nur für fortgeschrittene Felder nötig.

- Upstream-Schlüssel liegen in `~/.config/umsp/env`, nie in `config.toml`; `api_key_env` enthält
  nur den Variablennamen.
- Vorrang: `--config` > `$UMSP_CONFIG` > `~/.config/umsp/config.toml`;
  `$UMSP_LISTEN`, `$UMSP_STATE_DIR`, `$UMSP_ENV_FILE` überschreiben einzelne Pfade.
- Aufrufer sehen nur logische Modell-Ids. Das Gateway liest die Modellliste jedes Providers alle
  12 Stunden; `umsp catalog refresh` liest sofort. `allowed_models = ["*"]` (oder eine leere Liste)
  macht den vollen Katalog für einen Client sichtbar.

Minimales `~/.config/umsp/config.toml`:

```toml
[server]
listen = "127.0.0.1:3460"
state_dir = "~/.local/share/umsp"

[[providers]]
id = "deepseek"
vendor = "deepseek"                       # eingebauter Katalog; Endpunkte und Quirks kommen daher
base_url = "https://api.deepseek.com"
anthropic_base_url = "https://api.deepseek.com/anthropic"
api_key_env = "DEEPSEEK_API_KEY"          # nur der Name; der Wert liegt in env
protocols = ["chat", "responses", "messages"]
quirks = "deepseek"

[[models]]
id = "deepseek-v4.1-flash"                # Aufrufer kennen nur diese logische Id
aliases = ["deepseek-flash"]
context_length = 1048000
max_completion_tokens = 128000
capabilities = ["text", "vision", "tools", "reasoning"]
backends = [{ provider = "deepseek", upstream = "deepseek-flash" }]

[[clients]]
name = "hermes"
key_hash = "sha256:..."                   # geschrieben von `umsp client add`
key_prefix = "umsp_ab12cd34"
allowed_models = ["*"]
```

Volles Schema und CLI-Referenz: [docs/configuration.md](docs/configuration.md).

## Häufige Befehle

```bash
umsp provider list|add|remove|test      # Upstream-Instanzen; add nutzt den eingebauten Anbieterkatalog
umsp login|logout <provider>            # OAuth-Sitzungen (Grok, ChatGPT)
umsp model list|add|remove              # logische Modelle und Aliase
umsp model backend add|remove           # ein Backend an- oder abhängen
umsp client list|add|remove|rotate      # Client-Schlüssel und Grenzen
umsp env list|set|unset                 # Upstream-Schlüssel, maskiert
umsp usage summary|by-model|by-client|by-provider|prune
umsp usage history                     # Lebenszeitsummen aus dem Stundenarchiv
umsp doctor [--online]                  # Diagnose; --online verbraucht ein paar Tokens
```

Jeder Unterbefehl unterstützt `--json`.

## HTTP-Endpunkte

| Methode | Pfad | Auth | Zweck |
|---|---|---|---|
| GET | `/healthz` | Nein | Status, Zustand des Leistungsschalters, frische Nutzung |
| GET | `/metrics` | Nein | Prometheus-Text, nur Loopback |
| GET | `/v1/models` | Ja | Register der logischen Modelle |
| POST | `/v1/chat/completions` | Ja | Chat Completions, strömend und nicht strömend |
| POST | `/v1/responses` | Ja | Responses, strömend und nicht strömend |
| POST | `/v1/messages` | Ja | Anthropic Messages, strömend und nicht strömend |
| POST | `/v1/messages/count_tokens` | Ja | Weitergereicht, wo das Backend es unterstützt |
| HEAD | `/api/hello` | Nein | Verbindungsaufwärmen für Claude Code |

## Abos

Grok und ChatGPT nutzen OAuth-Sitzungen statt API-Schlüsseln; jede Provider-Id bekommt eine
eigene Sitzungsdatei.

```bash
umsp provider add --vendor grok && umsp login grok
umsp provider add --vendor chatgpt && umsp login chatgpt
```

Prüfe das Ergebnis der ChatGPT-Anmeldung im Terminal. Verwende `umsp login chatgpt --bind-legacy` bei älteren Sitzungen nur auf Aufforderung und nur mit dem ursprünglichen Konto.

Grok ist eine Abo-Integration über einen CLI-Proxy, keine offizielle API: sie kann ohne
Vorankündigung brechen und gegen die Nutzungsbedingungen von xAI verstoßen, einschließlich
Kontosperre. Verwenden Sie sie nur mit einem Konto, dessen Risiko Sie tragen. ChatGPT nutzt
Sign in with ChatGPT (PKCE auf `127.0.0.1`). Einzelheiten: [docs/model-routing.md](docs/model-routing.md).

## Dokumentation

| Dokument | Inhalt |
|---|---|
| [docs/configuration.md](docs/configuration.md) | Konfigurationsschema, CLI-Referenz, Abläufe für Provider/Modell/Client |
| [docs/operations.md](docs/operations.md) | Endpunkte, Metriken, Anfragejournal, Exit-Codes, systemd, Fehlersuche |
| [docs/protocols.md](docs/protocols.md) | Quirks je Upstream, Failover, Transparenz, SSE, Responses, Messages |
| [docs/model-routing.md](docs/model-routing.md) | Logische Modelle, Backends, Kapazitätsklassen, Pinning, Grok-Kontingent |
| [docs/protocol-matrix.md](docs/protocol-matrix.md) | Übersetzungsmatrix zwischen Protokollen und verlustbehaftete Felder |
| [docs/quirks.md](docs/quirks.md) | Katalog der Upstream-Quirks |
| [CONTRIBUTING.md](CONTRIBUTING.md) / [SECURITY.md](SECURITY.md) | Entwicklungsregeln / Meldung von Schwachstellen |

## Entwicklung

```bash
make check          # fmt + clippy -D warnings + Tests + Sprachprüfung nur Englisch
./scripts/build-musl.sh
```

Das Repository ist nur auf Englisch (`AGENTS.md`); lokalisierte Kopien dieser Seite liegen in
`README.<tag>.md`.

## License

[MIT](LICENSE) © 2026 YiLongMusk
