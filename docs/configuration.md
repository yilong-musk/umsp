# Configuration and CLI reference

This is the full reference for `config.toml` and the command-line interface. For a minimal example, see the [README](../README.md#configuration).

## Subcommands

Every subcommand supports `--json` (one line of valid JSON on stdout); `--config PATH` overrides the
config path globally.

`login`, `provider add` and `provider remove` use per-provider locks in the `sessions/`
directory next to the configuration file. This directory must be writable even for
API-key provider edits. If a login or refresh is in progress, retry a blocked edit
after it finishes. Do not delete lock files to bypass a busy session.

| Command | Description |
|---|---|
| `umsp serve [--listen ADDR]` | Start the data plane; prints the ready line to stdout and flushes it; logs go to stderr |
| `umsp init [--state-dir PATH] [--force]` | Create config.toml, env (0600), and the state directory |
| `umsp config path\|show [--redact]\|validate` | Inspect/validate configuration |
| `umsp check [--json]` | Validate config + keys + state directory; exit code 10 on failure |
| `umsp doctor [--online] [--json]` | More detailed diagnostics; `--online` actually probes upstreams |
| `umsp vendor list` | List built-in vendors (id, endpoint, protocols, quirks, auth, billing class, number of configured instances) |
| `umsp provider list\|add\|remove\|test` | Manage upstream providers; `add --vendor ID` takes the vendor id + key (endpoint/protocol come from the built-in catalog), `add --base-url URL --protocols …` adds an endpoint outside the catalog (`vendor = "custom"`), and every add gets a unique id; `list` merges circuit-breaker/recent status from `/healthz` |
| `umsp login <provider>` | Sign in to ChatGPT (browser) or Grok (device code). Each id has its own session file |
| `umsp logout <provider>` | Delete that provider's session file |
| `umsp env list\|set\|unset` | Manage upstream keys in the env file (masked display only; `set` hides input on a TTY) |
| `umsp model list [--aliases]\|add\|remove` | Manage the local model registry (logical id + aliases) |
| `umsp model backend add\|remove` | Attach/detach a backend for an existing model (`--first` inserts at the front of the tie-break order) |
| `umsp client list\|add\|remove\|rotate\|update` | Manage client keys (only SHA-256 stored); `list` shows limits and usage, `update` changes limits |
| `umsp key list\|add\|revoke` | Compatibility alias for `client` |
| `umsp usage summary\|by-client\|by-model\|by-protocol\|by-provider\|prune` | Aggregate the JSONL ledger |
| `umsp usage history` | Lifetime hourly archive (`--granularity hour\|day\|total`, `--since`, `--until`, `--provider`) |
| `umsp probe --provider ID [--protocol chat\|responses\|messages\|pi] [--model ID]` | Send one minimal request (chat by default) to a provider |
| `umsp call --model ID --prompt TEXT` | Call the upstream once directly (chat, non-streaming) |
| `umsp logs tail [--lines N] [--follow]` | Show the last N records across all ledger files and optionally follow new records |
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
# The callback page confirms receipt only. Check the terminal for success.
# Existing sessions keep working. Only if prompted, select the original account:
# umsp login chatgpt --bind-legacy
# For a different account, add another ChatGPT provider and log in with its id.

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
it automatically sends `SIGHUP` to trigger a hot reload (disable with `--no-reload`). Each authenticated request
keeps the configuration, upstream credentials and model list it saw at admission through final
accounting. New requests use the reloaded snapshot. Changes to providers or their credentials
reset in-memory health, circuit and routing state. The server ignores catalog refreshes from
earlier configurations. Changing `state_dir` requires a restart because `umsp serve` holds
the original PID file lock. A reload that changes this directory fails and leaves the active
configuration intact. A PID file left by a crashed server is unlocked and is never signalled. `umsp serve` refuses to start while another server holds the same pid file.

---

## Configuration schema

`~/.config/umsp/config.toml`:

```toml
[server]
listen = "127.0.0.1:3460"          # loopback only; doctor warns on non-loopback
max_body_bytes = 52428800          # 50 MiB per request
max_response_bytes = 16777216      # 16 MiB per buffered upstream response
max_buffered_bytes = 134217728     # 128 MiB shared payload budget
body_read_timeout_s = 60           # maximum time to receive the request body
stream_write_timeout_s = 30        # maximum wait to enqueue a stream chunk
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
billing = "subscription"           # optional override; built-in vendors inherit their class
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

# The vendor catalog lives in code (src/vendors.rs): open-design, deepseek, grok, chatgpt, openai, anthropic, qwen-token-plan, opencode-go, command-code, openrouter, radius, kimi-code, minimax, stepfun, mimo, zhipu.
# Each vendor also carries a billing class: subscription plans (open-design,
# grok, chatgpt, qwen-token-plan, opencode-go, command-code, radius,
# kimi-code, minimax, stepfun, mimo, zhipu) are preferred over metered
# accounts (deepseek, openrouter, openai, anthropic). The optional per-provider `billing` field
# overrides the inherited class; custom endpoints default to metered.
# `openai` is the Platform API key (`https://api.openai.com/v1`, Chat and Responses);
# `chatgpt` remains the separate subscription grant on the same host. `anthropic`
# is the native Messages API (`https://api.anthropic.com/v1`, Messages only):
# Chat and Responses clients are translated to `/v1/messages` rather than sent
# to Anthropic's evaluation-only OpenAI compatibility layer.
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
# `radius` is Earendil's Pi-native gateway (`https://radius.pi.dev/v1`). It speaks
# `pi-messages` only: `protocols = ["pi"]`. Chat/responses/messages clients reach
# it through translation; Pi clients can call `/v1/pi/messages` directly when the
# key grants `pi` (it is opt-in and never part of the default key). The key is
# `RADIUS_API_KEY` (a personal key uses the owner's Radius membership; a service
# account can only use pay-as-you-go credit). The model catalog is read from
# `GET /v1/config`, which carries context/output limits, modalities and reasoning.
# A membership is per person: do not share the key outside your organization.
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
# `kimi-code` is the Kimi Code membership host (`https://api.kimi.com/coding/v1`), not
# the Moonshot pay-as-you-go platform. Chat and Responses share that base; Messages is
# `https://api.kimi.com/coding`. The key variable is KIMI_CODE_API_KEY.
# `minimax` is the China M Plan (`https://api.minimax.cn/v1`); Messages is `/anthropic`.
# Models include `MiniMax-M4`. The key variable is MINIMAX_API_KEY.
# `stepfun` is Step Plan (`https://api.stepfun.com/step_plan/v1`); Messages is
# `https://api.stepfun.com/step_plan`. Models include `step-5`. The key variable is
# STEPFUN_API_KEY. Step Plan has no model list on its subscription host, so add its
# models statically: `umsp model add --id step-5 --backend stepfun:step-5` (repeat
# for step-5-preview, step-3.7-flash, step-3.5-flash, and step-router-v1).
# `mimo` is Xiaomi's China Token Plan host (`https://token-plan-cn.xiaomimimo.com/v1`).
# Singapore and Europe use `token-plan-{sgp,ams}.xiaomimimo.com` and need a custom
# provider. Chat and Responses share `/v1`; Messages is `/anthropic`. The key variable
# is MIMO_API_KEY; `tp-` keys are plan keys and `sk-` keys are pay-as-you-go keys.
# `zhipu` is the GLM Coding Plan: Chat `https://open.bigmodel.cn/api/coding/paas/v4`,
# Messages `/api/anthropic`, Responses `/api/v1` (responses_base_url). The key variable
# is ZHIPU_API_KEY. The plan quota is readable with that key; team plans may also need
# the organization and project headers, which the quota poller does not send.
# These five vendors expose their plan quota to the same key; the health loop polls it
# every four minutes and feeds the usage class (see docs/model-routing.md).
# `responses_base_url` is only needed when Responses has a different base from Chat.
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
- Explicit process environment variables take precedence over the env file and stay fixed until
  restart. Keep rotating credentials in the env file only. UMSP reads it at startup and on SIGHUP.
- Config precedence: `--config` > `$UMSP_CONFIG` > `~/.config/umsp/config.toml`; `$UMSP_LISTEN`
  overrides the listen address, `$UMSP_STATE_DIR` overrides the state directory, `$UMSP_ENV_FILE`
  overrides the env file path.
- `/v1/models` shows exactly one entry per logical model, with no provider / upstream fields; view
  aliases with `umsp model list --aliases`.

## Request and response limits

All byte and time limits must be positive. The gateway returns HTTP 408 for an upload that
exceeds `body_read_timeout_s` and HTTP 413 for a request over `max_body_bytes`. It checks
the cumulative bytes even when the sender omits `Content-Length`.

`max_response_bytes` covers buffered inference, buffered Pi streams, error bodies and catalog
downloads. An oversized successful inference response returns HTTP 502 with
`upstream_response_too_large`. The gateway preserves an upstream error status when it discards
an oversized error body.

`max_buffered_bytes` limits the total payload bytes held for requests, buffered responses
and queued stream data across the process. Allow extra memory for parsed JSON, translations,
protocol state, HTTP buffers and caches. Capacity exhaustion before response headers returns
HTTP 503 with `buffer_capacity`. A local buffer limit does not trigger a second inference call.

An active stream ends if the gateway cannot queue a chunk within `stream_write_timeout_s`
or reserve its bytes. The ledger records `downstream_write_timeout` or `buffer_capacity`.
Final stream frames have a maximum wait of five seconds. The upstream idle deadline is separate.

---

## Source IP attribution

Requests are not restricted by source IP. The effective client IP is resolved
only for the ledger row (`client_ip`), so one key used from several machines
stays traceable:

- The socket peer is used directly for non-loopback peers.
- UMSP listens on loopback, so proxied requests arrive with peer `127.0.0.1`;
  the attributed IP is the **rightmost** `X-Forwarded-For` entry — the one the
  trusted proxy wrote. Entries left of it are client-supplied and ignored, and
  a non-parsing rightmost entry falls back to the peer address. Configure the
  proxy to overwrite the header (Caddy: `header_up X-Forwarded-For {remote_host}`).
- **TCP passthrough edges need PROXY protocol.** A layer-4 proxy (e.g. haproxy
  in `mode tcp`) re-originates the connection, so the TLS terminator sees the
  proxy's address, not the client's — every public request would be attributed
  to one shared loopback identity. The real IP only survives if the proxy emits
  PROXY protocol (haproxy: `send-proxy-v2`, plus `check-send-proxy` on health
  checks) and the TLS terminator parses it **before** the handshake. In Caddy
  (>= 2.7) that is a dedicated listener with an explicit `tls` marker after the
  wrapper:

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
  Omit `expires_at` for a key that never expires. A placeholder such as
  `9999-12-31T23:59:59Z` exceeds the supported timestamp range and fails validation.
- From that instant every request with the key gets `401 key_expired`
  (`authentication_error` on `/v1/messages`).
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
- UMSP reserves a positive integer output limit before a budgeted model call. It applies the
  limit to the outgoing request, including translated attempts. Chat uses the larger of
  `max_tokens` and `max_completion_tokens` multiplied by `n`. Responses uses `max_output_tokens`,
  Messages uses `max_tokens`, and Pi uses `options.maxTokens`. The configured model limit
  supplies the default and caps larger requests. If the model limit is unknown, supply an
  explicit limit. Invalid or missing limits return `400 output_limit_required`.
- Each budgeted call reserves one of 1,024 writer slots before contacting the provider.
  When all slots are taken, new budgeted calls receive `503 budget_unavailable`. A dedicated
  writer batches pending charges under the usage file lock. Buffered calls wait for the
  write result before returning. Streams wait before closing. Disconnects leave queued charges
  with the writer. A failed write logs `budget_persist_failed`.
- A missing usage file starts a new budget history. An unreadable or invalid file or a failed
  write blocks budgeted calls with `503 budget_unavailable`. Restore access and send SIGHUP
  before restarting. The running process retains pending charges in memory and retries them on
  reload or the next settlement. A restart loses changes that could not be written.
- A call whose reservation does not fit in `budget - used - reserved` is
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
