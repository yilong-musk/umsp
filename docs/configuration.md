# Configuration and CLI reference

This is the full reference for `config.toml` and the command-line interface. For a minimal example, see the [README](../README.md#configuration).

## Subcommands

Every subcommand supports `--json` (one line of valid JSON on stdout); `--config PATH` overrides the
config path globally.

| Command | Description |
|---|---|
| `umsp serve [--listen ADDR]` | Start the data plane; prints the ready line to stdout and flushes it; logs go to stderr |
| `umsp init [--state-dir PATH] [--force]` | Create config.toml, env (0600), and the state directory |
| `umsp config path\|show [--redact]\|validate` | Inspect/validate configuration |
| `umsp check [--json]` | Validate config + keys + state directory; exit code 10 on failure |
| `umsp doctor [--online] [--json]` | More detailed diagnostics; `--online` actually probes upstreams |
| `umsp vendor list` | List built-in vendors (id, endpoint, protocols, quirks, auth, number of configured instances) |
| `umsp provider list\|add\|remove\|test` | Manage upstream providers; `add --vendor ID` takes the vendor id + key (endpoint/protocol come from the built-in catalog), `add --base-url URL --protocols …` adds an endpoint outside the catalog (`vendor = "custom"`), and every add gets a unique id; `list` merges circuit-breaker/recent status from `/healthz` |
| `umsp login <provider>` | Device-code sign-in for one Grok subscription provider. Each id has its own session file |
| `umsp logout <provider>` | Delete that provider's session file |
| `umsp env list\|set\|unset` | Manage upstream keys in the env file (masked display only; `set` hides input on a TTY) |
| `umsp model list [--aliases]\|add\|remove` | Manage the local model registry (logical id + aliases) |
| `umsp model backend add\|remove` | Attach/detach a backend for an existing model (`--first` inserts at the front of the tie-break order) |
| `umsp client list\|add\|remove\|rotate\|update\|unbind` | Manage client keys (only SHA-256 stored); `list` shows the TOFU device binding and limits, `update` changes limits, `unbind` clears the binding |
| `umsp key list\|add\|revoke\|unbind` | Compatibility alias for `client` |
| `umsp usage summary\|by-client\|by-model\|by-protocol\|prune` | Aggregate the JSONL ledger |
| `umsp probe --provider ID [--protocol chat\|responses] [--model ID]` | Send one minimal request (chat by default) to a provider |
| `umsp call --model ID --prompt TEXT` | Call the upstream once directly (chat, non-streaming) |
| `umsp logs tail [--lines N] [--follow]` | View the request ledger |
| `umsp logs export --since 24h --out PATH` | Export the ledger |
| `umsp version [--json]` | Version + build target |
| `umsp completion bash\|zsh\|fish` | Generate a completion script |

Examples:

```bash
# Built-in vendor catalog: endpoints, protocols, and quirks come from it
umsp vendor list

# Add a provider: supply only the vendor id and key (the key is read from stdin, not argv / history)
read -rsp 'DeepSeek key: ' K && echo
printf '%s\n' "$K" | umsp provider add --vendor deepseek

# The same vendor can be added repeatedly: each add gets its own id (deepseek, deepseek-2…),
# endpoints come from the catalog, and instances neither overwrite nor merge with each other
umsp provider add --vendor deepseek --no-key

# Endpoints outside the catalog are first-class: give the base URL and the protocols it
# serves. `vendor = "custom"` is written, the id defaults to the host's first label, and
# the key variable to <ID>_API_KEY. `--anthropic-base-url` and `--quirks` are optional;
# custom providers use auth = "api_key" (OAuth stays vendor-bound).
umsp provider add --base-url https://api.example.com/v1 \
  --protocols chat,responses --anthropic-base-url https://api.example.com --no-key

# A provider entry without a vendor (neither a catalog id nor "custom") is rejected by
# `umsp check` (provider_vendor_missing): define the endpoint through `provider add`.

# Grok subscription accounts are the same shape: one provider id, one session.
# `grok` and `grok-2` do not share a refresh token. Sign in each id on its own.
umsp provider add --vendor grok
umsp login grok
umsp provider add --vendor grok
umsp login grok-2
umsp model add --id grok-4.7 --backend grok:grok-4.7 --backend grok-2:grok-4.7

# ChatGPT subscription accounts use Sign in with ChatGPT, not the Grok device code.
# The session file is still one per provider id. The data plane is Responses only,
# with store=false and a required stream. On a headless host, forward the printed
# 127.0.0.1 callback port and open the URL on a machine that has a browser.
umsp provider add --vendor chatgpt
umsp login chatgpt

# Experimental / account risk: Grok support uses a public CLI OAuth client and the
# `cli-chat-proxy` subscription endpoint. It is not an official xAI API integration: it can
# break without notice and may violate xAI's terms of service, including account suspension.
# Use it only with an account you are willing to risk. Session tokens stay in
# sessions/<id>.json (0600) and are never written to logs or config.
# The gateway sends the required x-grok-client-version; if xAI raises the
# minimum, set UMSP_GROK_CLI_VERSION in the env file and restart.

# Attach another backend to an existing model (insert at the front of the tie-break order)
umsp model backend add claude-haiku-5.5 \
  --backend deepseek-2:deepseek-flash --first

# Keys in the env file are shown masked only
umsp env list

# One logical model, two upstream backends. Config order breaks ties; usage gates selection.
umsp model add --id deepseek-v4.1-flash \
  --backend open-design:deepseek-v4.1-flash \
  --backend deepseek:deepseek-flash \
  --alias deepseek-flash --context-length 1048000 --max-completion-tokens 128000 \
  --capability text,vision,tools,reasoning --display-name "DeepSeek V4.1 Flash"

umsp client add --name hermes --models 'deepseek-*,claude-*' --protocols chat --json
umsp usage summary --since 24h --json
umsp doctor --json
```

When the CLI modifies configuration (or upstream keys via `umsp env set|unset`) it uses `toml_edit`
for `config.toml` to preserve comments and formatting, writes a temporary file, then atomically
replaces it with `rename`; if a running `umsp serve` still holds the lock on `state_dir/umsp.pid`,
it automatically sends `SIGHUP` to trigger a hot reload (disable with `--no-reload`). On `SIGHUP`
the server atomically replaces its configuration, upstream env keys, HTTP client timeout, ledger
store, and device bindings as one snapshot. A pid file left behind by a crashed server is not locked
and is never signalled. `umsp serve` refuses to start while another server holds the same pid file.

---

## Configuration schema

`~/.config/umsp/config.toml`:

```toml
[server]
listen = "127.0.0.1:3460"          # loopback only; doctor warns on non-loopback
max_body_bytes = 52428800          # 50 MiB; 413 if exceeded
request_timeout_s = 600            # total duration for non-streaming
stream_idle_timeout_s = 300        # streaming: max gap between two upstream data chunks
stream_header_timeout_s = 300      # streaming: max wait for upstream response headers (OD)
stream_keepalive_s = 15            # streaming: silence period before sending ": keep-alive"
state_dir = "~/.local/share/umsp"   # ledger and pid file
responses_emit_event_lines = true  # whether Responses streaming adds `event: <type>` lines (default true)
log_retention_days = 30            # default retention for umsp usage prune

[[providers]]
id = "open-design"
vendor = "open-design"             # built-in vendor: endpoints and quirks come from the catalog
base_url = "https://amr-link.open-design.ai/v1"
anthropic_base_url = ""            # optional; Messages / count_tokens use it
api_key_env = "OPEN_DESIGN_API_KEY" # variable name only; the value lives in the env file
protocols = ["chat", "responses", "messages"]
quirks = "opendesign"              # opendesign | deepseek | none

[[providers]]
id = "deepseek"
vendor = "deepseek"
base_url = "https://api.deepseek.com"
anthropic_base_url = "https://api.deepseek.com/anthropic"
api_key_env = "DEEPSEEK_API_KEY"
protocols = ["chat", "responses", "messages"]
quirks = "deepseek"                # also determines the count_tokens proxy

# The vendor catalog lives in code (src/vendors.rs): open-design, deepseek, grok, chatgpt, qwen-token-plan, opencode-go, command-code, openrouter.
# Instances added with `--base-url` carry vendor = "custom" and keep their own endpoint,
# protocols, and quirks; a provider with neither a catalog vendor nor "custom" is rejected.
# `command-code` is the Command Code Provider API (`https://api.commandcode.ai/provider/v1`).
# The $1 Go plan has no API access. GOAT, Pro, Max, Team, and Provider do. The key is
# the Studio API key (`COMMAND_CODE_API_KEY`). A model's `supported_endpoints` narrows
# which of chat, responses, and messages that backend is called with. Claude rows are
# Messages only, so a Chat client is translated onto `/messages` instead of being
# rejected by the upstream.
# `openrouter` is `https://openrouter.ai/api/v1` with `OPENROUTER_API_KEY`; Messages is
# under `https://openrouter.ai/api`. Its model rows list `endpoints` (not
# `supported_endpoints`) and `top_provider.max_completion_tokens`; both are read.
# `opencode-go` is the OpenCode Go subscription host (`https://opencode.ai/inference/go`),
# not the pay-as-you-go host and not the free models. The key is a Console API key.
# Requests send `User-Agent: umsp/<version>` and `x-opencode-session`. A client header
# with that name is kept; otherwise the gateway hashes the model and the first message.
# `qwen-token-plan` is the Qwen Token Plan console host, not pay-as-you-go DashScope
# and not the international qwencloudapi.com host.
# Chat: https://token-plan.maas.qianwenaiapi.com/compatible-mode/v1
# Responses: https://token-plan.maas.qianwenaiapi.com/compatible-mode/v1/responses
# Messages: https://token-plan.maas.qianwenaiapi.com/apps/anthropic
# The key variable is QWEN_TOKEN_PLAN_API_KEY. Protocols: chat, responses, messages.
# token-plan.cn-beijing.maas.aliyuncs.com still answers, but it is not the console URL.
# Adding a vendor requires changing that one place and rebuilding; an unknown vendor in the config fails validation.
# `auth = "oauth"` (grok) stores one session per provider id under sessions/<id>.json.
# `auth = "api_key"` (the default) still reads api_key_env from the env file.

[[models]]
id = "deepseek-v4.1-flash"          # logical model: callers only know this id
aliases = ["deepseek-flash"]        # compatibility with older clients
context_length = 1048000            # flattened context_length (Hermes reads this)
max_completion_tokens = 128000
capabilities = ["text", "vision", "tools", "reasoning"]
display_name = "DeepSeek V4.1 Flash"
backends = [                        # tie-break order; usage and balance gate health selection
  { provider = "open-design", upstream = "deepseek-v4.1-flash" },
  { provider = "deepseek",    upstream = "deepseek-flash" },
]
created = 1789026056

[[clients]]
name = "hermes"
key_hash = "sha256:<64 hex>"       # written by `umsp client add`
key_prefix = "umsp_ab12cd34"
allowed_models = ["deepseek-*", "claude-*"]   # glob, empty = *
allowed_protocols = ["chat", "responses"]  # chat / responses / messages
expires_at = "2026-12-25T02:00:00Z"        # optional; see "Client limits"
max_concurrency = 1                        # optional, 1-9
budget_tokens = 5000000                    # optional lifetime token budget
```

Conventions:

- Upstream keys live only in `~/.config/umsp/env`; the config contains only `api_key_env`; env file
  permissions must be 0600.
- Environment variables take precedence over the env file (both systemd `EnvironmentFile` and shell
  overrides apply).
- Config precedence: `--config` > `$UMSP_CONFIG` > `~/.config/umsp/config.toml`; `$UMSP_LISTEN`
  overrides the listen address, `$UMSP_STATE_DIR` overrides the state directory, `$UMSP_ENV_FILE`
  overrides the env file path.
- `/v1/models` shows exactly one entry per logical model, with no provider / upstream fields; view
  aliases with `umsp model list --aliases`.

## Device binding (TOFU)

Every client key is bound to one device by trust-on-first-use: the key starts
unbound, the first authenticated request binds it to the effective source IP,
and later requests from any other IP get `403 device_mismatch`. The error body
never reveals the bound IP. Bindings live in `state_dir/client-bindings.json`
(written atomically by the data plane, never in config.toml) and survive
restarts; a corrupt file starts empty with an operational warning.

Effective IP resolution:

- The socket peer is used directly for non-loopback peers.
- UMSP listens on loopback, so proxied requests arrive with peer `127.0.0.1`;
  the real client IP is the **rightmost** `X-Forwarded-For` entry — the one the
  trusted proxy wrote. Entries left of it are client-supplied and ignored, and
  a non-parsing rightmost entry falls back to the peer address. Configure the
  proxy to overwrite the header (Caddy: `header_up X-Forwarded-For {remote_host}`).
- **TCP passthrough edges need PROXY protocol.** A layer-4 proxy (e.g. haproxy
  in `mode tcp`) re-originates the connection, so the TLS terminator sees the
  proxy's address, not the client's — every public key would bind to one shared
  loopback identity. The real IP only survives if the proxy emits PROXY
  protocol (haproxy: `send-proxy-v2`, plus `check-send-proxy` on health checks)
  and the TLS terminator parses it **before** the handshake. In Caddy (>= 2.7)
  that is a dedicated listener with an explicit `tls` marker after the wrapper:

  ```
  servers 127.0.0.1:8445 {
      listener_wrappers {
          proxy_protocol {
              allow 127.0.0.1/32 ::1/128
              fallback_policy reject
          }
          tls
      }
  }
  ```

  Without the `tls` marker the handshake receives the raw PROXY bytes and
  fails. Use a TLS-level health check (`check-ssl` in haproxy) so probes do not
  abort mid-handshake.
- In-process requests without a socket peer (tests) are treated as loopback.

Lifecycle:

- `umsp client list` shows `bound_ip` per client (`-` when unbound).
- `umsp client unbind <name>` clears the binding; the next request re-binds.
  Use it when the bound device's IP changes (dynamic broadband, travel).
- `umsp client rotate <name>` issues a new key and clears the binding;
  `remove` clears it too, so a re-added name never inherits an old binding.
- The server re-reads the binding file on SIGHUP, so CLI edits reach the
  running data plane without a restart.
- A first-use binding that cannot be persisted fails the request closed
  (`500 binding_persist_failed`) instead of silently resetting TOFU.

Limits: devices behind one NAT share a public IP and cannot be told apart;
binding is per key, so issue one key per device. Binding events (`client_bound`,
`device_mismatch`) go to the operational log with both IPs; ledger rows carry
`client_ip` for attribution.

## Client limits

Every limit below is optional and per client; an unset limit means "no limit".
Limits are stored on the `[[clients]]` entry in `config.toml`, set with
`umsp client add` and changed later with `umsp client update` (no key rotation
needed). Edits reach a running server through the usual `SIGHUP` reload.

### Expiry

```bash
umsp client add --name hermes --expires-in 30d    # 90m / 12h / 30d / 2w
umsp client update hermes --expires-in 7d         # new lifetime counted from now
umsp client update hermes --no-expiry             # never expires
```

- Only relative durations are accepted on the CLI; they are stored as an
  absolute whole-second UTC timestamp, `expires_at = "2026-12-25T02:00:00Z"`.
  No `expires_at` means the key never expires.
- From that instant every request with the key gets `401 key_expired`
  (`authentication_error` on `/v1/messages`). Expiry is checked before the
  device binding, so an expired key never claims a binding.
- A malformed `expires_at` fails `umsp check` and is treated as expired at
  runtime (fail closed).
- `umsp client rotate` keeps the expiry; `umsp client list` shows it.

### Concurrency

```bash
umsp client add --name hermes --max-concurrency 1   # 1-9
umsp client update hermes --max-concurrency 2
umsp client update hermes --no-concurrency-limit
```

- `max_concurrency = N` caps the model calls (`/v1/chat/completions`,
  `/v1/responses`, `/v1/messages`) a key may have in flight. A call over the
  cap is rejected at once with `429 concurrency_limit` and `Retry-After: 1`
  (`rate_limit_error` on `/v1/messages`); nothing is queued. Each refusal is
  a ledger row with `error_code = "concurrency_limit"` (no model: the body is
  not read).
- A slot is held until the response body is fully sent or the client
  disconnects, so a stream occupies its slot for its whole life.
- `/v1/models` and `/v1/messages/count_tokens` are exempt: agents call them
  next to a running stream.
- Counts are in memory: a restart starts from zero, and a reload applies the
  new cap to the next admission without cutting running calls.

### Token budget

```bash
umsp client add --name hermes --budget-tokens 5000000
umsp client update hermes --budget-tokens 8000000   # raise; consumption kept
umsp client update hermes --reset-usage             # consumption back to 0
umsp client update hermes --no-budget               # lift it (forgets consumption)
```

- `budget_tokens = N` is a lifetime total of input + output tokens as reported
  by the upstream (the ledger's `prompt_tokens + completion_tokens`). It never
  resets on its own.
- Before a model call the output it may produce is reserved: its cap —
  `max_tokens` / `max_completion_tokens` (Chat, the larger one),
  `max_output_tokens` (Responses), `max_tokens` (Messages) — times `n` on Chat.
  A call without a cap reserves the model's `max_completion_tokens` (the
  upstream applies its own default), and a cap above that is clamped to it.
  A call whose reservation does not fit in `budget - used - reserved` is
  refused with `403 budget_exhausted` (`permission_error` on `/v1/messages`),
  and so is every call once nothing is left. Output therefore never overruns
  the budget, as long as the model's `max_completion_tokens` is accurate.
- Input tokens are not reserved (the gateway has no tokenizer): the last
  admitted call may overshoot the budget by its own input. After it, the key
  is refused.
- When a call finishes, its real usage is charged and its reservation released
  (when the response body is done). A call that reached the upstream but has
  no reliable usage — the client disconnected mid-call, or a successful
  upstream reported none — is charged at least its reservation, so walking
  away before the final usage frame is not free. Calls refused before or by
  the upstream (4xx/5xx) are not charged. `count_tokens` is free.
- A budgeted client cannot switch the usage report off: on a Chat stream an
  explicit `stream_options.include_usage: false` is overridden to `true`
  (ledger quirk `forced_include_usage`).
- Consumption is tracked only while a budget is set, starting at zero, and
  persists in `state_dir/client-usage.json` (mode 0600); the server and the
  CLI serialize their updates with an `flock` on `client-usage.json.lock`.
  `umsp client list` shows `used/budget`. `remove` and `--no-budget` forget
  it; `rotate` keeps it.
- `--reset-usage` rewrites the file at once, but a running server keeps
  admitting from its in-memory total until the reload that follows the edit
  (or its next charge for that key). With `--no-reload`, send the server
  `SIGHUP` yourself.
- Refusals are ledger rows with `error_code = "budget_exhausted"`.
