# UMSP — Universal Model Service Provider

[![CI](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml/badge.svg)](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.88+-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[German](README.de.md) | English | [Spanish](README.es.md) | [French](README.fr.md) | [Japanese](README.ja.md) | [Korean](README.ko.md) | [Portuguese](README.pt.md) | [Russian](README.ru.md) | [Chinese (Simplified)](README.zh-CN.md) | [Chinese (Traditional)](README.zh-TW.md)

A **single-binary, loopback-only** AI gateway. It exposes OpenAI Chat Completions, OpenAI
Responses, Anthropic Messages, and Pi-native `pi-messages` on one port, forwards each request
to an upstream, and translates between protocols when the backend cannot speak the caller one.
`pi` is opt-in per client key. No UI, database, Redis, or Docker.

## Built-in vendors

`umsp vendor list` prints the catalog below. `provider add --vendor <id>` turns one vendor
into an independent provider instance: adding the same vendor twice yields `deepseek` and
`deepseek-2`, each with its own key and OAuth session.

<table>
  <thead>
    <tr><th width="180">Provider</th><th>Protocols</th><th>Auth</th><th>Notes</th></tr>
  </thead>
  <tbody>
    <tr><td><img src="docs/assets/open-design.png" width="18" height="18" align="absmiddle" alt="OpenDesign">&nbsp;OpenDesign</td><td>Chat · Responses · Messages</td><td>API key</td><td>OpenAI-compatible reseller</td></tr>
    <tr><td><img src="docs/assets/deepseek.png" width="18" height="18" align="absmiddle" alt="DeepSeek">&nbsp;DeepSeek</td><td>Chat · Responses · Messages</td><td>API key</td><td>Official API</td></tr>
    <tr><td><img src="docs/assets/grok.png" width="18" height="18" align="absmiddle" alt="Grok">&nbsp;Grok</td><td>Responses</td><td>OAuth (device code)</td><td>Subscription, experimental</td></tr>
    <tr><td><img src="docs/assets/chatgpt.png" width="18" height="18" align="absmiddle" alt="ChatGPT">&nbsp;ChatGPT</td><td>Responses</td><td>OAuth (PKCE)</td><td>ChatGPT plan</td></tr>
    <tr><td><img src="docs/assets/openai.png" width="18" height="18" align="absmiddle" alt="OpenAI">&nbsp;OpenAI</td><td>Chat · Responses</td><td>API key</td><td>Platform API key</td></tr>
    <tr><td><img src="docs/assets/anthropic.png" width="18" height="18" align="absmiddle" alt="Anthropic">&nbsp;Anthropic</td><td>Messages</td><td>API key</td><td>Official Messages API</td></tr>
    <tr><td><img src="docs/assets/qwen-token-plan.png" width="18" height="18" align="absmiddle" alt="Qwen Token Plan">&nbsp;Qwen&nbsp;Token&nbsp;Plan</td><td>Chat · Responses · Messages</td><td>API key</td><td>Token Plan console host</td></tr>
    <tr><td><img src="docs/assets/opencode-go.png" width="18" height="18" align="absmiddle" alt="OpenCode Go">&nbsp;OpenCode&nbsp;Go</td><td>Chat · Responses · Messages</td><td>API key</td><td>Subscription, no quota API</td></tr>
    <tr><td><img src="docs/assets/command-code.png" width="18" height="18" align="absmiddle" alt="Command Code">&nbsp;Command&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API key</td><td>Provider API (GOAT and up)</td></tr>
    <tr><td><img src="docs/assets/openrouter.png" width="18" height="18" align="absmiddle" alt="OpenRouter">&nbsp;OpenRouter</td><td>Chat · Responses · Messages</td><td>API key</td><td>Aggregator</td></tr>
    <tr><td><img src="docs/assets/radius.png" width="18" height="18" align="absmiddle" alt="Radius">&nbsp;Radius</td><td>Pi-native</td><td>API key</td><td>Pi-native gateway (pi-messages)</td></tr>
    <tr><td><img src="docs/assets/kimi-code.png" width="18" height="18" align="absmiddle" alt="Kimi Code">&nbsp;Kimi&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API key</td><td>Subscription, quota API</td></tr>
    <tr><td><img src="docs/assets/minimax.png" width="18" height="18" align="absmiddle" alt="MiniMax">&nbsp;MiniMax</td><td>Chat · Messages</td><td>API key</td><td>Subscription, quota API</td></tr>
    <tr><td><img src="docs/assets/stepfun.png" width="18" height="18" align="absmiddle" alt="StepFun">&nbsp;StepFun</td><td>Chat · Messages</td><td>API key</td><td>Subscription, static models</td></tr>
    <tr><td><img src="docs/assets/mimo.png" width="18" height="18" align="absmiddle" alt="Xiaomi MiMo">&nbsp;Xiaomi&nbsp;MiMo</td><td>Chat · Responses · Messages</td><td>API key</td><td>Subscription, quota API</td></tr>
    <tr><td><img src="docs/assets/zhipu.png" width="18" height="18" align="absmiddle" alt="Zhipu GLM">&nbsp;Zhipu&nbsp;GLM</td><td>Chat · Responses · Messages</td><td>API key</td><td>Subscription, quota API</td></tr>
  </tbody>
</table>

A provider outside the catalog is added with `provider add --base-url URL --protocols chat,responses`
and stored as `vendor = "custom"`.

## Quick start

### Install

Release package (no Rust toolchain needed on the server):

```bash
tar -xzf umsp-<version>-x86_64-unknown-linux-musl.tar.gz
sha256sum -c umsp-<version>-x86_64-unknown-linux-musl.tar.gz.sha256
install -Dm755 umsp-<version>-x86_64-unknown-linux-musl/umsp ~/.local/bin/umsp
file ~/.local/bin/umsp                   # static-pie linked
```

Tags publish signed archives; check them with [`umsp.pub`](umsp.pub) (minisign). Installing
is up to you — the repository has no host access. See
[Installing a release](docs/operations.md#installing-a-release).

### Build from source

```bash
sudo apt-get install -y musl-tools
rustup target add x86_64-unknown-linux-musl
git clone https://github.com/yilong-musk/umsp.git && cd umsp
./scripts/build-musl.sh                  # output in dist/
```

### Run

```bash
umsp init                                # config.toml, env (0600), state directory
$EDITOR ~/.config/umsp/env               # add upstream keys, e.g. DEEPSEEK_API_KEY=...
umsp client add --name default           # prints the client key once (umsp_...)
umsp check --json                        # must be green
umsp serve                               # prints {"event":"ready",...}
```

`umsp init` writes a working config with OpenDesign and DeepSeek; add more vendors with
`umsp provider add --vendor <id>`.

### First request

```bash
export UMSP_API_KEY=umsp_xxx
curl -s http://127.0.0.1:3460/v1/models -H "x-api-key: $UMSP_API_KEY" | jq

curl -s http://127.0.0.1:3460/v1/chat/completions \
  -H "x-api-key: $UMSP_API_KEY" -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"Reply with only: OK"}]}' | jq
```

`Authorization: Bearer ***` is equivalent to `x-api-key`.

### Client keys and limits

Each key can carry optional limits; unset means unlimited. Set them on
`umsp client add` and change them with `umsp client update <name>`:

- `--expires-in 30d` — reject the key after that (`--no-expiry` removes it).
- `--max-concurrency 1` — at most N (1-9) model calls in flight (`--no-concurrency-limit`).
- `--budget-tokens 5000000` — lifetime token budget (`--reset-usage` / `--no-budget`).

Keys are not bound to a device or IP. One key per device is still recommended: it gives
per-device revocation and cleaner `umsp usage by-client` numbers.
Details: [docs/configuration.md](docs/configuration.md#client-limits).

## Configuration

`umsp init` writes `~/.config/umsp/config.toml`. Providers, models, and clients are
managed from the CLI; hand-editing is only needed for advanced fields.

- Upstream keys live in `~/.config/umsp/env`, never in `config.toml`; `api_key_env` holds
  the variable name only.
- Precedence: `--config` > `$UMSP_CONFIG` > `~/.config/umsp/config.toml`;
  `$UMSP_LISTEN`, `$UMSP_STATE_DIR`, `$UMSP_ENV_FILE` override individual paths.
- Callers see logical model ids only. The gateway reads each provider's model list every
  12 hours, and `umsp catalog refresh` reads immediately. `allowed_models = ["*"]` (or an
  empty list) exposes the full catalog to a client.

Minimal `~/.config/umsp/config.toml`:

```toml
[server]
listen = "127.0.0.1:3460"
state_dir = "~/.local/share/umsp"

[[providers]]
id = "deepseek"
vendor = "deepseek"                       # built-in catalog; endpoints and quirks come from it
base_url = "https://api.deepseek.com"
anthropic_base_url = "https://api.deepseek.com/anthropic"
api_key_env = "DEEPSEEK_API_KEY"          # name only; the value lives in env
protocols = ["chat", "responses", "messages"]
quirks = "deepseek"

[[models]]
id = "deepseek-v4.1-flash"                # callers only know this logical id
aliases = ["deepseek-flash"]
context_length = 1048000
max_completion_tokens = 128000
capabilities = ["text", "vision", "tools", "reasoning"]
backends = [{ provider = "deepseek", upstream = "deepseek-flash" }]

[[clients]]
name = "hermes"
key_hash = "sha256:..."                   # written by `umsp client add`
key_prefix = "umsp_ab12cd34"
allowed_models = ["*"]
```

Full schema and CLI reference: [docs/configuration.md](docs/configuration.md).

## Common commands

```bash
umsp provider list|add|remove|test      # upstream instances; add uses the built-in vendor catalog
umsp login|logout <provider>            # OAuth sessions (Grok, ChatGPT)
umsp model list|add|remove              # logical models and aliases
umsp model backend add|remove           # attach/detach a backend
umsp client list|add|remove|rotate      # client keys and limits
umsp env list|set|unset                 # upstream keys, masked
umsp usage summary|by-model|by-client|by-provider|prune
umsp usage history                     # lifetime totals from the hourly archive
umsp doctor [--online]                  # diagnostics; --online spends a few tokens
```

Every subcommand supports `--json`.

## HTTP endpoints

| Method | Path | Auth | Purpose |
|---|---|---|---|
| GET | `/healthz` | No | Status, circuit state, fresh usage |
| GET | `/metrics` | No | Prometheus text, loopback only |
| GET | `/v1/models` | Yes | Logical model registry |
| POST | `/v1/chat/completions` | Yes | Chat Completions, streaming and non-streaming |
| POST | `/v1/responses` | Yes | Responses, streaming and non-streaming |
| POST | `/v1/messages` | Yes | Anthropic Messages, streaming and non-streaming |
| POST | `/v1/pi/messages` | Yes | Pi-native `pi-messages`; always SSE, opt-in via `allowed_protocols = ["pi"]` |
| POST | `/v1/messages/count_tokens` | Yes | Proxied where the backend supports it |
| HEAD | `/api/hello` | No | Claude Code connection warm-up |

## Subscriptions

Grok and ChatGPT use OAuth sessions instead of API keys; every provider id gets its own
session file.

```bash
umsp provider add --vendor grok && umsp login grok
umsp provider add --vendor chatgpt && umsp login chatgpt
```

Check the terminal for the ChatGPT sign-in result. For older sessions, use `umsp login chatgpt --bind-legacy` only when prompted and only with the original account.

Grok is a CLI-proxy subscription integration, not an official API: it can break without
notice and may violate xAI's terms of service, including account suspension. Use it only
with an account you are willing to risk. ChatGPT uses Sign in with ChatGPT (PKCE on
`127.0.0.1`). Details: [docs/model-routing.md](docs/model-routing.md).

## Documentation

| Document | Contents |
|---|---|
| [docs/configuration.md](docs/configuration.md) | Config schema, CLI reference, provider/model/client workflows |
| [docs/operations.md](docs/operations.md) | Endpoints, metrics, ledger, exit codes, systemd, troubleshooting |
| [docs/protocols.md](docs/protocols.md) | Per-upstream quirks, failover, transparency, SSE, Responses, Messages |
| [docs/model-routing.md](docs/model-routing.md) | Logical models, backends, capacity classes, pinning, Grok quota |
| [docs/protocol-matrix.md](docs/protocol-matrix.md) | Cross-protocol translation matrix and lossy fields |
| [docs/quirks.md](docs/quirks.md) | Upstream quirk catalog |
| [CONTRIBUTING.md](CONTRIBUTING.md) / [SECURITY.md](SECURITY.md) | Development rules / vulnerability reporting |

## Development

```bash
make check          # fmt + clippy -D warnings + tests + English-only langcheck
./scripts/build-musl.sh
```

The repository is English-only (`AGENTS.md`); localized copies of this page live in
`README.<tag>.md`.

## License

[MIT](LICENSE) © 2026 YiLongMusk
