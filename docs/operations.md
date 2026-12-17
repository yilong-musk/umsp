# Operations

Day-two operations: HTTP surface, metrics, ledger, systemd, and diagnostics. For protocol and failover semantics see [protocols.md](protocols.md).

## HTTP endpoints

| Method | Path | Auth | Description |
|---|---|---|---|
| GET | `/healthz` | No | Gateway and provider status, including `circuit`/`failures`/`opened_at`/`reason` and a fresh `usage` snapshot (`remaining_fraction`, `windows`, `reset_in_s`); `?probe=1` performs a real probe (cached 30s; DS checks balance first so no tokens are spent) |
| GET | `/metrics` | No | Prometheus text (`text/plain; version=0.0.4`), aggregated in memory, does not hit upstreams; loopback only (non-loopback sources get 403 `loopback_only`) |
| HEAD | `/api/hello` | No | 204, Claude Code connection warm-up |
| GET | `/v1/models` | Yes | Local registry, with flattened `context_length` / `max_completion_tokens` / `capabilities` / `display_name` plus a `meta` envelope for gateway-metadata consumers |
| POST | `/v1/chat/completions` | Yes | Non-streaming forwarding + streaming SSE pass-through (`stream: true`, OD / DS) |
| POST | `/v1/responses` | Yes | OpenAI Responses non-streaming + streaming (OpenDesign and DeepSeek) |
| POST | `/v1/messages` | Yes | Anthropic Messages non-streaming + streaming (OpenDesign and DeepSeek; preserves `?beta=true`) |
| POST | `/v1/messages/count_tokens` | Yes | DS proxies to `{ds_anthropic}/v1/messages/count_tokens` (200); OD returns 501 `not_supported_error` (not forwarded) |
| any | `/v1/responses/*` | Yes | `501 unsupported_endpoint`: `input_tokens`, `GET /{id}`, cancel, and input_items are not proxied |

Authentication accepts the Bearer scheme in the `Authorization` header, or the `x-api-key` header
(both values are the same client key); client keys are stored only as `sha256:<hex>` + prefix,
comparison is constant-time, and plaintext never appears in logs.

UMSP requests `TCP_NODELAY` on each accepted client connection. This lets the gateway send
small SSE frames promptly when a client delays acknowledgments, at the cost of potentially
sending more small packets. The gateway continues with the socket defaults if the option
fails. This setting leaves connections to upstream providers unchanged.

### Prometheus `/metrics`

```bash
curl -s http://127.0.0.1:3460/metrics
```

Prometheus text format (`text/plain; version=0.0.4; charset=utf-8`), all from process memory and
reset on restart; rendering only reads memory and sends no upstream requests, with responses < 1 ms
(measured).

| Metric | Type | Labels | Semantics |
|---|---|---|---|
| `umsp_requests_total` | counter | `provider,model,protocol,status,stream` | Incremented once per **completed client request**; `model` is the logical model id and `provider` is the one that actually served it (after failover, the one that took over); maps one-to-one to ledger lines |
| `umsp_request_duration_seconds` | histogram | `provider,model,protocol` | End-to-end latency, buckets 0.05/0.1/0.25/0.5/1/2/5/10/30/60/300 |
| `umsp_ttft_seconds` | histogram | `provider,model,protocol` | Time to first byte for streaming; non-streaming has no TTFT and produces no series |
| `umsp_tokens_total` | counter | `provider,model,direction` | `direction=input\|output\|cached\|cache_creation\|reasoning`; records only tokens the upstream **actually reported** (no series for 0) |
| `umsp_upstream_errors_total` | counter | `provider,code` | Recorded on **every failed upstream attempt** (`upstream_502`, `upstream_timeout`…), including primary-provider failures absorbed by retry/failover |
| `umsp_circuit_open` | gauge | `provider` | 1 = circuit open or half-open, 0 = closed; every provider in the config appears |
| `umsp_inflight_requests` | gauge | `provider` | Number of requests currently waiting on a provider; drops as soon as the request/stream finishes (cancellation also returns it) |

Accounting rules (aligned with `umsp usage`):

- A client request counts only once in `/metrics`: `requests_total` + one `duration` (+ `ttft` for
  streaming); the sum of `requests_total` series == number of ledger lines.
- When failover succeeds, the skipped backend's failure is not recorded as another request, only in
  `upstream_errors_total`; therefore `upstream_errors_total` can exceed `requests_total`.
- The `model` label uses the canonical logical model ID. Missing and unrecognized names share
  `unknown`. Request IDs, client names, keys and upstream model names stay out of metrics.
- `prompt_tokens` is the **full input** on every protocol. Anthropic reports `input_tokens`
  without the cached parts, so the gateway adds `cache_read_input_tokens` and
  `cache_creation_input_tokens` into `prompt_tokens` while keeping them as the `cached` and
  `cache_creation` breakdowns. `total_tokens = prompt_tokens + completion_tokens`. A request whose
  upstream reports no usage records zeros and the `usage_missing` quirk instead of an estimate.
- `/metrics`, like `/healthz`, does not require a client key and only accepts loopback sources; when
  the listen address is configured as non-loopback, these two endpoints also return
  `403 loopback_only`.

### Errors generated by the gateway

Protocol-native shape + `X-UMSP-Code` response header:

```json
{"error":{"message":"unknown model 'nope'","type":"not_found_error","code":"model_not_found","param":null}}
```

UMSP returns protocol-specific errors with neutral messages. Most request-related 4xx responses
keep their HTTP status. See the [mapping](protocols.md#fully-transparent-to-clients-provider-invisible).

---

## Request ledger and usage

UMSP writes one JSON line per request to `state_dir/logs/YYYY-MM-DD.jsonl`. New ledger files
and exports use mode `0600`. The writer also restricts existing files when it opens them for
append. The gateway records status, request IDs and error codes. Raw upstream error bodies are
excluded. Older files may still contain those bodies. Protect historical logs and earlier exports.
A failed stream can have HTTP status 200 and an `error_code`. Usage summaries and hourly
archives count such requests as errors. Requests that reach routing get one record even if no
backend supports the operation, all backends are unavailable or the client disconnects.
`duration_ms` includes all attempts through completion. Provider health tracks each attempt
separately.

`umsp logs tail --lines N` limits the initial output to N records across all daily files.
`--follow` tracks each file's read offset and picks up new files as the date changes.

```
ts, request_id, client, client_ip, protocol, requested_model, provider, upstream_model,
stream, status, upstream_status, prompt_tokens, completion_tokens, cached_tokens,
cache_creation_tokens, reasoning_tokens, ttft_ms, duration_ms, bytes_in, bytes_out, error_code,
upstream_request_id, client_disconnected, fallbacks, quirks
```

- No prompt/body is recorded by default.
- Responses `input_tokens_details.cached_tokens` and `cache_write_tokens` populate
  `cached_tokens` and `cache_creation_tokens` respectively. Both are already part
  of `prompt_tokens`. Missing details count as zero, not proof of a cache miss.
- `client_ip` is the effective source IP resolved at auth time (proxy-aware);
  it is attribution only and never restricts a request. Absent on pre-routing
  error rows.
- Each line is a single `write_all` (single-line atomic); under 50-way concurrent load no lines are
  lost or interleaved (regression test `concurrent_appends_never_merge_or_drop_lines`).

Accounting semantics of `fallbacks` and the provider fields:

| Field | Meaning |
|---|---|
| `provider` / `upstream_model` | The backend that **actually served** this request: after failover, the one failed over to |
| `fallbacks` | Number of failovers: `0` = the first backend succeeded on the first try, `1..n-1` = how many times it skipped and switched |
| `quirks` | On failover, appends `fallback_from:<primary provider id>`; also keeps markers such as `injected_include_usage`, `usage_missing` |
| `status` | HTTP status returned to the client (a successful failover is 200, not the primary backend's 5xx) |

`/metrics` is consistent with it: `umsp_requests_total` counts once by the final provider; the
primary provider's failure only goes into `umsp_upstream_errors_total`.

Query and cleanup:

```bash
umsp usage summary --since 24h --json                    # totals/buckets/tokens
umsp usage summary --since 7d --provider deepseek --json # only the provider that actually served
umsp usage summary --since 7d --client planner --protocol chat --json
umsp usage by-client|by-model|by-protocol|by-provider --since 30d --json
umsp usage prune --days 30 --json    # keep the last 30 days; today's file is never deleted
umsp usage prune --before 30d        # equivalent form (mutually exclusive with --days)
```

`umsp usage by-provider` lists every configured provider instance, including instances with zero
traffic in the window; a provider that was removed from the config still appears while the ledger
holds rows for it. Tokens are booked to the instance that actually served the request.

`usage summary` and the `usage by-*` commands aggregate records as they scan the daily files.
Memory grows with the longest line and the number of distinct keys in the output.

These reports and `logs export` skip unreadable files and malformed rows. Invalid UTF-8 now
affects only the damaged line. Earlier versions skipped the entire file. If a read fails partway
through a file, the commands retain earlier records and continue with the next file. Archive
refresh stops on read errors or malformed records, but can defer an incomplete final line.
Pruning also rejects incomplete records.

The ledger is pruned after `log_retention_days` (30 days by default), so lifetime questions use the
durable hourly archive instead:

```bash
umsp usage history                                    # lifetime totals per provider
umsp usage history --granularity hour --since 24h     # one row per provider per hour
umsp usage history --granularity day --since 30d      # one row per provider per local day
umsp usage history --provider open-design --since 2026-11-01T00:00:00+08:00 --until 2026-12-01T00:00:00+08:00
```

- Archive files live in `state_dir/usage/hourly/`, one file per ledger day; each line is one
  provider's counters for one UTC hour. `umsp usage prune` locks the archive, rebuilds all
  eligible days and checks each source before removal. Read, parse or publication errors stop
  cleanup. Future cutoffs are rejected. Today's ledger stays active.
- `--since all` (the default) starts at the earliest archived hour; `--until` defaults to now and
  accepts an RFC3339 timestamp, a bare `YYYY-MM-DD` (local midnight), or a duration measured back
  from now (`--until 1d` = up to one day ago). Granularity is `hour`, `day`, or `total` (the
  default).
- For `--since`, `--until` and `--before`, a bare date starts at local midnight. If the
  clock jumps forward at midnight, the cutoff is the instant of the jump. For a repeated
  midnight, specify an RFC3339 timestamp with an explicit offset. Relative durations use
  elapsed time, so `1d` always means 24 hours.
- Hour buckets are UTC in `--json` and rendered in local time in the human output; day buckets use
  local dates. `--granularity total` includes configured providers with zero traffic and reports
  each provider's `first_hour` / `last_hour`. Provider ids are the identity: removing a provider
  keeps its archive, and re-adding the same id continues that history (use a new id for a fresh
  bucket).
- Refresh resumes from the last complete record in an append-only ledger. The checkpoint in
  `.sources.json` binds each offset to its ledger and published archive file. A replacement,
  truncation or mismatched archive causes a full rebuild. An unfinished last record waits for
  the next refresh and blocks pruning. Keep the hourly archive backed up because a rebuild
  can recover only days still present in the ledger.

- In `summary`, `requests` / `by_status` / `by_protocol` / `by_model` / `by_client` / `by_provider`
  all aggregate the same set of records, and the sum of buckets always equals `requests` (unit test
  `aggregate_buckets_and_tokens_match_the_record_count`).
- `prune` deletes whole files by date; even `--days 0` does not delete today's ledger; the deletion
  count and paths appear in `--json`'s `removed_count` / `removed`.
- Retention is controlled by `log_retention_days` (serve never deletes automatically; prune is
  invoked by a human or a scheduled job).

---

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success |
| 2 | Usage error (including clap parse failures and duplicate client additions) |
| 3 | Network/timeout |
| 4 | Upstream banned/rate-limited/insufficient balance |
| 5 | Target does not exist (model/provider/client) |
| 6 | Circuit open |
| 10 | Other (including `umsp check`/`doctor` validation failures) |

In `--json` mode, failures also print one line to stdout:

```json
{"ok":false,"error":{"code":"CONFIG_INVALID","message":"..."}}
```

---

## systemd (user unit)

```bash
install -Dm644 deploy/umsp.service ~/.config/systemd/user/umsp.service
systemctl --user daemon-reload
systemctl --user enable --now umsp
systemctl --user status umsp
journalctl --user -u umsp -f
```

UMSP reads `~/.config/umsp/env` directly. To upgrade an existing installation, install the
updated unit as above, run `systemctl --user daemon-reload` and then `systemctl --user restart umsp`.
Remove any `EnvironmentFile` override that imports the same keys. Explicit process variables take
precedence until the process restarts. Subsequent file rotations take effect on SIGHUP.

`UMask=0077` restricts new files to the service user. `ProtectHome=read-only` and
`ReadWritePaths=%h/.local/share/umsp %h/.config/umsp/sessions` allow writes to state and sessions.

Hardening already baked into the unit (`deploy/umsp.service`, passes `systemd-analyze verify`):

| Directive | Value | Effect |
|---|---|---|
| `MemoryMax` | `256M` | If exceeded, the process is OOM-killed by the cgroup and restarted via `Restart=on-failure` (measured peak 14 MB, ample headroom) |
| `TasksMax` | `256` | Thread/task limit |
| `LimitNOFILE` | `8192` | Concurrent connection fd limit |
| `NoNewPrivileges` / `ProtectSystem=strict` / `ProtectHome=read-only` | — | Read-only system and home directories; only the state directory (ledger, token usage) and `sessions/` are writable |
| `PrivateTmp` | `true` | Private /tmp |

Prerequisites: `~/.local/bin/umsp` exists, `umsp init` has generated
`~/.config/umsp/{config.toml,env}`, and `umsp doctor` is all green. `umsp doctor` probes `/metrics`
when serve is running (skipped = not running, not counted as failure).

---

## Installing a release

Releases are build artifacts only. Publishing a tag does not contact, configure,
or update any host, and the repository holds no deploy key or host address.

Pushing an annotated tag `vX.Y.Z` (the number must equal `version` in
`Cargo.toml`, and the commit must already be on `main`) runs CI and publishes
`umsp-<version>-x86_64-unknown-linux-musl.tar.gz` with its `.sha256` as a GitHub
Release. Re-run the tag's workflow run from Actions to rebuild and republish
it; assets are uploaded with `--clobber`.

Install or upgrade from the archive:

```bash
version=0.2.2
base="https://github.com/yilong-musk/umsp/releases/download/v${version}"
name="umsp-${version}-x86_64-unknown-linux-musl"
curl -fLO "$base/${name}.tar.gz"
curl -fLO "$base/${name}.tar.gz.sha256"
sha256sum -c "${name}.tar.gz.sha256"
tar -xzf "${name}.tar.gz"
"./${name}/umsp" version            # must print the tag's version
cp -a ~/.local/bin/umsp ~/.local/bin/umsp.bak
install -Dm755 "${name}/umsp" ~/.local/bin/umsp
systemctl --user restart umsp        # only if you run the unit
curl -fsS http://127.0.0.1:3460/healthz
```

The archive contains `umsp`, `config.example.toml`, `umsp.service`, and
`README.md`. It never contains configuration, credentials, sessions, or the
ledger; those stay on the host and survive upgrades.

Roll back by installing the saved binary the same way, then restarting the
unit. Keep the backup until `/healthz` reports the expected version.

### Verifying a release (optional)

Every release archive is signed with [minisign](https://jedisct1.github.io/minisign/).
The public key is committed as [`umsp.pub`](../umsp.pub); its key ID is
`DF38540589CD1246`.

```bash
curl -fsSLO https://raw.githubusercontent.com/yilong-musk/umsp/main/umsp.pub
minisign -Vm umsp-<version>-x86_64-unknown-linux-musl.tar.gz -p umsp.pub
```

A valid archive prints `Signature and comment signature verified`. The
`.sha256` file remains available for tooling that does not speak minisign;
verification is optional and changes nothing about installing the archive.

---

## Troubleshooting

| Symptom | Diagnosis |
|---|---|
| Exits immediately on startup | `umsp check --json` to see `errors`; `umsp doctor` for specific items |
| All requests return 401 | No client configured or wrong key: `umsp client list` (prefix only), and `umsp client rotate NAME` if needed |
| 404 `model_not_found` | `umsp model list` to confirm the canonical id; use `--aliases` to look up aliases |
| 403 `model_not_allowed` | The client's `allowed_models` glob does not match |
| Streaming hangs/is very slow | Check `ttft_ms` in the ledger; `upstream_stream_timeout` means the upstream sent no data for 300s, so adjust `stream_idle_timeout_s` |
| `upstream_stream_error` mid-stream | The upstream disconnected; the gateway already sent a protocol-native error event and `[DONE]`, and the client can retry |
| 502 `upstream_unreachable` / 504 `upstream_timeout` | `umsp probe --provider open-design`; check the network and `base_url` |
| 500 `upstream_key_missing` | The corresponding `api_key_env` is missing from `~/.config/umsp/env` (the log has the provider name) |
| 413 | Request body exceeds `server.max_body_bytes` |
| Upstream 401/5xx becomes 502 | Match `x-umsp-request-id` to the ledger and inspect `upstream_status` and `error_code` |
| Config changes do not take effect | Run `umsp config validate`, then `kill -HUP $(cat ~/.local/share/umsp/umsp.pid)` |
| Find a request in the logs | `umsp logs tail --lines 50` (stderr carries runtime log JSON) |

`umsp doctor --online` sends a real `max_tokens=1` request to each provider (spends a very small
number of tokens).

---

## Measurements (2026-11-19, 2 vCPU / 2 GB cloud host)

| Metric | Measured |
|---|---|
| Release binary (musl, strip + LTO) | **6,309,264 B ≈ 6.02 MiB** |
| Idle RSS | **4,228 kB ≈ 4.13 MiB** (5,796 kB after 37 requests, VmHWM 6,000 kB) |
| `GET /v1/models` latency | Average over 20 runs **0.53 ms** (min 0.41 / max 1.87 ms) |
| `GET /healthz` latency | Average over 20 runs **0.42 ms** |
| Non-streaming Chat round trip (OD, single) | **1.50–1.62 s** (almost entirely upstream time) |
| Cold start (process start → ready line) | **9 ms** (`/proc` timing; about 31 ms including shell startup) |
| Thread count | 3 |

See `docs/internal/m0-verification.md` for build/test commands and full evidence.

Known trade-off: the request body is read entirely into memory (limit 50 MiB), so handling a request
near the limit peaks at about 57 MiB RSS; streaming forwarding processes chunk by chunk.

---

## Load and resources (2026-11-19)

`bash scripts/load-test.sh` (self-hosted fake upstream + isolated config/state directories,
automatically cleaned up afterwards) measured on a 2 vCPU / 2 GB cloud host:

| Scenario | Result |
|---|---|
| 50 concurrent non-streaming × 30s | **100,944 requests, 0 failures**, 3,362 rps, p95 22.3 ms, peak RSS **14.0 MB** |
| 20 concurrent streaming × 60s | **16,848 requests, 0 failures**, TTFT p50 **4.1 ms** / p95 6.1 ms, RSS 13.7 MB |
| Fixed 10,000 requests | Completed in 3.36 s (2,975 rps), RSS **13.7 MB → 13.7 MB** (no growth) |
| Cold start → `/healthz` 200 | **16–136 ms** (including polling granularity) |
| Idle RSS / binary | **7.3 MB** / **6,612,368 B ≈ 6.31 MiB** (musl release, stripped; glibc release 6,491,400 B) |
| `/metrics` and ledger consistency | Sum of `umsp_requests_total` series **127,792** == JSONL lines **127,792**; `ttft_seconds_count` 16,848 == streaming request count |

The load test also found and fixed a real defect: under concurrency, single-line ledger writes with
`writeln!` were split into two `write` calls, losing 2,790/129,279 lines (2.2%) at 50-way concurrency.
Now a single line is one `write_all` plus an in-process mutex. See
`docs/internal/m5-verification.md` for the full commands and output.

---

## Gateway request benchmark

The phase 6C comparison used a local Chat mock with `--nodelay`, synthetic credentials and
eight persistent HTTP/1.1 connections over loopback. Each client sent 16 warmup requests
followed by 1,000 timed JSON requests or 125 timed SSE requests per case. Requests carried
63 alternating messages (about 65 KiB). The mock returned a short JSON reply or 128 text
deltas without artificial delays. Chat used the native protocol. Messages required translation
in both directions.

Each of three paired rounds started fresh gateway processes and alternated build order.
Both the gateway and mock used four Tokio workers. Temporary ledgers used memory-backed
storage. The comparison checked HTTP status, response content, output token counts, event
order and identical response bytes across clients, builds and rounds.

TTFT covered the interval from sending the request to parsing the first nonempty text delta.
Total time included reading the full reply. Peak RSS came from the gateway process's Linux
`VmHWM`, including startup and warmup.

The following medians of per-round measurements came from an Intel Core i5-12400 running
Linux x86-64 under WSL2 with Rust 1.94.1. The candidate included the listener and translation
changes, before the final adjustment to release scratch space at stream termination. All
108,000 timed requests returned HTTP 200 and matched the expected responses.

| Client / format | Build | Requests/s | TTFT p50 / p95 / p99 (ms) | Total p50 / p95 / p99 (ms) | Peak RSS (KiB) |
|---|---|---:|---:|---:|---:|
| Chat JSON | `ad51ef7` | 1,514 | — | 1.64 / 17.99 / 89.76 | 21,580 |
| Chat JSON | Candidate | 1,843 | — | 1.85 / 7.32 / 60.27 | 21,904 |
| Messages JSON | `ad51ef7` | 3,366 | — | 1.91 / 4.90 / 8.23 | 19,380 |
| Messages JSON | Candidate | 1,830 | — | 1.96 / 4.74 / 75.27 | 21,896 |
| Chat SSE | `ad51ef7` | 186 | 2.50 / 47.81 / 48.18 | 44.07 / 48.22 / 52.05 | 14,048 |
| Chat SSE | Candidate | 1,741 | 1.76 / 3.26 / 4.33 | 4.25 / 6.89 / 8.66 | 15,692 |
| Messages SSE | `ad51ef7` | 202 | 2.34 / 44.79 / 48.07 | 44.04 / 48.27 / 51.65 | 13,820 |
| Messages SSE | Candidate | 1,652 | 1.98 / 4.00 / 5.48 | 4.54 / 7.49 / 9.42 | 16,116 |

The large SSE difference depends on socket behavior. In a separate single-connection control
with 20 timed Chat streams, enabling only the listener's `TCP_NODELAY` on the candidate lowered
median completion time from 44.45 to 2.49 ms. Real upstream token delays can dominate this effect.
Peak RSS increased for all four cases. Concurrent builds caused host stalls during the JSON
tests. Messages JSON throughput fell and p99 rose in this run, but the direction changed across
repeats.

A separate JSON check ran on the same host after competing builds finished. Each of eight
clients sent 500 timed requests per case in each of three paired rounds. All 48,000 timed
requests passed the same checks. The table shows medians across those rounds.

| Client | Build | Requests/s | Total p50 / p95 / p99 (ms) | Peak RSS (KiB) |
|---|---|---:|---:|---:|
| Chat | `ad51ef7` | 5,713 | 1.291 / 2.167 / 2.950 | 16,944 |
| Chat | Candidate | 5,914 | 1.255 / 2.014 / 2.622 | 17,080 |
| Messages | `ad51ef7` | 5,150 | 1.435 / 2.289 / 2.984 | 16,812 |
| Messages | Candidate | 5,507 | 1.335 / 2.130 / 2.801 | 16,472 |

The Messages JSON slowdown did not recur in this shorter run. The variation across runs
limits what these measurements can predict for other workloads.

## Usage query benchmark

The table shows medians from three runs on an Intel Core i5-12400 under Linux x86-64
(WSL2) with Rust 1.94.1 release builds. Each synthetic daily ledger held 1,000,000 rows
(364,424,299 bytes) across 32 clients, four providers, eight models and three protocols.

| Query | Peak RSS at `4f69e58` | Peak RSS with streaming aggregation | Reduction | Elapsed before / after |
|---|---:|---:|---:|---:|
| `usage summary --json` | 1,002,112 KiB | 6,272 KiB | 99.4% | 1.66 s / 0.89 s |
| `usage by-client --json` | 1,002,240 KiB | 6,144 KiB | 99.4% | 2.86 s / 0.80 s |

The phase 6A comparison used GNU time to measure each binary against the same temporary
JSONL file. Request and client counts matched at both 10,000 and 1,000,000 rows. Both queries
returned equivalent JSON after excluding the dynamic `until` timestamp. Timings excluded data
generation and depended on the host and file cache.

## Build verification

CI runs the workspace tests on stable Rust and the minimum version from `Cargo.toml`.
Both jobs use the committed lockfile. The static Linux musl release build depends on
both test jobs and the dependency policy check. See [Contributing](../CONTRIBUTING.md)
for local commands.

## Known limitations

- `/metrics` aggregates only in process memory and resets on restart; there is no remote storage and
  no multi-replica aggregation (single-instance gateway, within this milestone's scope).
- Usage queries scan the selected JSONL files synchronously. Wider date ranges cost more time.
  Run or schedule `umsp usage prune --days N` to limit how much raw data stays on disk.
- The gateway does not terminate TLS or enforce request-rate limits (RPM); put it behind a reverse
  proxy (see [source IP attribution](configuration.md#source-ip-attribution) for the
  `X-Forwarded-For` requirements). Multi-replica/Redis aggregation and a UI are not implemented.
  Per-client token budgets are enforced (see [configuration.md](configuration.md#client-limits)).
