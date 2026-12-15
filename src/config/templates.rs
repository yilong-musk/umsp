pub const CONFIG_TEMPLATE: &str = r#"# umsp — AI Gateway configuration
# Secrets live in ~/.config/umsp/env (mode 0600) and are referenced by api_key_env.
#
# Provider ids are full product names, not in-house abbreviations: once several
# upstreams exist, "od" could mean anything. Lowercase letters, digits, "." and
# "-" only.

[server]
listen = "127.0.0.1:3460"
max_body_bytes = 52428800
max_response_bytes = 16777216
max_buffered_bytes = 134217728
body_read_timeout_s = 60
stream_write_timeout_s = 30
request_timeout_s = 600
stream_idle_timeout_s = 300
stream_header_timeout_s = 300
stream_keepalive_s = 15
state_dir = "~/.local/share/umsp"
responses_emit_event_lines = true
log_retention_days = 30

[[providers]]
id = "open-design"
vendor = "open-design"
base_url = "https://amr-link.open-design.ai/v1"
api_key_env = "OPEN_DESIGN_API_KEY"
protocols = ["chat", "responses", "messages"]
quirks = "opendesign"

[[providers]]
id = "deepseek"
vendor = "deepseek"
base_url = "https://api.deepseek.com"
anthropic_base_url = "https://api.deepseek.com/anthropic"
api_key_env = "DEEPSEEK_API_KEY"
protocols = ["chat", "responses", "messages"]
quirks = "deepseek"

# Grok subscription. Each `umsp provider add --vendor grok` is its own account
# (grok, grok-2, …) with its own session file. Sign in with `umsp login <id>`.
# Protocols: responses only. Do not set api_key_env.
# [[providers]]
# id = "grok"
# vendor = "grok"
# auth = "oauth"
# base_url = "https://cli-chat-proxy.grok.com/v1"
# protocols = ["responses"]

# A model is one logical entry for clients. `backends` lists the upstreams that
# can serve it. Providers with an open circuit or an exhausted balance are
# skipped. Subscription plans are tried before metered accounts: subscriptions
# are ordered by remaining quota (no usage data counts as 0%), while metered
# accounts are shuffled among the healthy ones. Later backends cover retryable
# failures (same protocol, one hop each, never a loop).
# Providers and upstream ids stay internal; clients only see `id`/aliases.
[[models]]
id = "deepseek-v4.1-flash"
aliases = ["deepseek-flash"]
context_length = 1048000
max_completion_tokens = 128000
capabilities = ["text", "vision", "tools", "reasoning"]
display_name = "DeepSeek V4.1 Flash"
backends = [
  { provider = "open-design", upstream = "deepseek-v4.1-flash" },
  { provider = "deepseek", upstream = "deepseek-flash" },
]

# `claude`-named so Claude Code's model discovery keeps it (it only lists ids
# containing "claude"/"anthropic").
[[models]]
id = "claude-haiku-5.5"
context_length = 1000000
max_completion_tokens = 128000
capabilities = ["text", "vision", "tools", "reasoning"]
display_name = "Claude Haiku 5.5"
backends = [
  { provider = "open-design", upstream = "claude-haiku-5.5" },
]

# Client keys are created with `umsp client add --name <name>`; only hashes are stored.
# [[clients]]
# name = "planner"
# key_hash = "sha256:<64 hex chars>"
# key_prefix = "umsp_ab12cd34"
# allowed_models = ["deepseek-*", "claude-*"]
# allowed_protocols = ["chat", "responses", "messages"]
# Optional limits (omit = unlimited); see docs/configuration.md#client-limits.
# expires_at = "2026-12-25T02:00:00Z"   # set with --expires-in 30d
# max_concurrency = 1                   # 1-9 model calls in flight
# budget_tokens = 5000000               # lifetime token budget
"#;

pub const ENV_TEMPLATE: &str = r#"# umsp environment file (mode 0600) — loaded by systemd and by the umsp CLI.
# Never commit this file. Set the real upstream keys below.
#OPEN_DESIGN_API_KEY=
#DEEPSEEK_API_KEY=
"#;
