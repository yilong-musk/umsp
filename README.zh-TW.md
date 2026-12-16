# UMSP — Universal Model Service Provider

[![CI](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml/badge.svg)](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.88+-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[Deutsch](README.de.md) | [English](README.md) | [Español](README.es.md) | [Français](README.fr.md) | [日本語](README.ja.md) | [한국어](README.ko.md) | [Português](README.pt.md) | [Русский](README.ru.md) | [简体中文](README.zh-CN.md) | 繁體中文

**單一二進位、只監聽回環位址**的 AI 閘道。它一個埠同時提供 OpenAI Chat Completions、OpenAI Responses 與 Anthropic Messages，把每個請求轉給上游，並在後端不會說呼叫方的協議時做協議翻譯。沒有 UI、資料庫、Redis 或 Docker。

## 內建廠商

`umsp vendor list` 印出下面的目錄。`provider add --vendor <id>` 會把一個廠商變成獨立的 provider 實例：同一廠商加入兩次會得到 `deepseek` 與 `deepseek-2`，各自有自己的金鑰與 OAuth 工作階段。

<table>
  <thead>
    <tr><th width="180">供應商</th><th>協議</th><th>認證</th><th>說明</th></tr>
  </thead>
  <tbody>
    <tr><td><img src="docs/assets/open-design.png" width="18" height="18" align="absmiddle" alt="OpenDesign">&nbsp;OpenDesign</td><td>Chat · Responses · Messages</td><td>API 金鑰</td><td>OpenAI 相容轉售商</td></tr>
    <tr><td><img src="docs/assets/deepseek.png" width="18" height="18" align="absmiddle" alt="DeepSeek">&nbsp;DeepSeek</td><td>Chat · Responses · Messages</td><td>API 金鑰</td><td>官方 API</td></tr>
    <tr><td><img src="docs/assets/grok.png" width="18" height="18" align="absmiddle" alt="Grok">&nbsp;Grok</td><td>Responses</td><td>OAuth（裝置碼）</td><td>訂閱，實驗性</td></tr>
    <tr><td><img src="docs/assets/chatgpt.png" width="18" height="18" align="absmiddle" alt="ChatGPT">&nbsp;ChatGPT</td><td>Responses</td><td>OAuth（PKCE）</td><td>ChatGPT 方案</td></tr>
    <tr><td><img src="docs/assets/openai.png" width="18" height="18" align="absmiddle" alt="OpenAI">&nbsp;OpenAI</td><td>Chat · Responses</td><td>API 金鑰</td><td>Platform API 金鑰</td></tr>
    <tr><td><img src="docs/assets/anthropic.png" width="18" height="18" align="absmiddle" alt="Anthropic">&nbsp;Anthropic</td><td>Messages</td><td>API 金鑰</td><td>官方 Messages API</td></tr>
    <tr><td><img src="docs/assets/qwen-token-plan.png" width="18" height="18" align="absmiddle" alt="Qwen Token Plan">&nbsp;Qwen&nbsp;Token&nbsp;Plan</td><td>Chat · Responses · Messages</td><td>API 金鑰</td><td>Token Plan 主控台主機</td></tr>
    <tr><td><img src="docs/assets/opencode-go.png" width="18" height="18" align="absmiddle" alt="OpenCode Go">&nbsp;OpenCode&nbsp;Go</td><td>Chat · Responses · Messages</td><td>API 金鑰</td><td>訂閱，無額度介面</td></tr>
    <tr><td><img src="docs/assets/command-code.png" width="18" height="18" align="absmiddle" alt="Command Code">&nbsp;Command&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API 金鑰</td><td>Provider API（GOAT 以上）</td></tr>
    <tr><td><img src="docs/assets/openrouter.png" width="18" height="18" align="absmiddle" alt="OpenRouter">&nbsp;OpenRouter</td><td>Chat · Responses · Messages</td><td>API 金鑰</td><td>聚合器</td></tr>
    <tr><td><img src="docs/assets/radius.png" width="18" height="18" align="absmiddle" alt="Radius">&nbsp;Radius</td><td>Pi 原生</td><td>API 金鑰</td><td>Pi 原生閘道（pi-messages）</td></tr>
    <tr><td><img src="docs/assets/kimi-code.png" width="18" height="18" align="absmiddle" alt="Kimi Code">&nbsp;Kimi&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API 金鑰</td><td>訂閱，額度 API</td></tr>
    <tr><td><img src="docs/assets/minimax.png" width="18" height="18" align="absmiddle" alt="MiniMax">&nbsp;MiniMax</td><td>Chat · Messages</td><td>API 金鑰</td><td>訂閱，額度 API</td></tr>
    <tr><td><img src="docs/assets/stepfun.png" width="18" height="18" align="absmiddle" alt="StepFun">&nbsp;StepFun</td><td>Chat · Messages</td><td>API 金鑰</td><td>訂閱，模型需手動設定</td></tr>
    <tr><td><img src="docs/assets/mimo.png" width="18" height="18" align="absmiddle" alt="Xiaomi MiMo">&nbsp;Xiaomi&nbsp;MiMo</td><td>Chat · Responses · Messages</td><td>API 金鑰</td><td>訂閱，額度 API</td></tr>
    <tr><td><img src="docs/assets/zhipu.png" width="18" height="18" align="absmiddle" alt="Zhipu GLM">&nbsp;Zhipu&nbsp;GLM</td><td>Chat · Responses · Messages</td><td>API 金鑰</td><td>訂閱，額度 API</td></tr>
  </tbody>
</table>

目錄之外的 provider 用 `provider add --base-url URL --protocols chat,responses` 加入，存成 `vendor = "custom"`。

## 快速開始

### 安裝

發行包（伺服器上不需要 Rust 工具鏈）：

```bash
tar -xzf umsp-<version>-x86_64-unknown-linux-musl.tar.gz
sha256sum -c umsp-<version>-x86_64-unknown-linux-musl.tar.gz.sha256
install -Dm755 umsp-<version>-x86_64-unknown-linux-musl/umsp ~/.local/bin/umsp
file ~/.local/bin/umsp                   # 以 static-pie 連結
```

推送 tag 會發布已簽名的封存檔；用 [`umsp.pub`](umsp.pub)（minisign）檢查。安裝由你自己做——倉庫不持有任何主機存取權。見[安裝發行包](docs/operations.md#installing-a-release)。

### 從原始碼建置

```bash
sudo apt-get install -y musl-tools
rustup target add x86_64-unknown-linux-musl
git clone https://github.com/yilong-musk/umsp.git && cd umsp
./scripts/build-musl.sh                  # 產物在 dist/
```

### 執行

```bash
umsp init                                # config.toml、env（0600）、狀態目錄
$EDITOR ~/.config/umsp/env               # 填入上游金鑰，例如 DEEPSEEK_API_KEY=...
umsp client add --name default           # 用戶端金鑰只印一次（umsp_...）
umsp check --json                        # 必須全綠
umsp serve                               # 印出 {"event":"ready",...}
```

`umsp init` 會寫出一份可用的設定，內含 OpenDesign 與 DeepSeek；用 `umsp provider add --vendor <id>` 加入更多廠商。

### 第一個請求

```bash
export UMSP_API_KEY=umsp_xxx
curl -s http://127.0.0.1:3460/v1/models -H "x-api-key: $UMSP_API_KEY" | jq

curl -s http://127.0.0.1:3460/v1/chat/completions \
  -H "x-api-key: $UMSP_API_KEY" -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"Reply with only: OK"}]}' | jq
```

`Authorization: Bearer ***` 與 `x-api-key` 等價。

### 用戶端金鑰與限額

每把金鑰可以帶可選限額；不設就是不限。在 `umsp client add` 時設定，之後用 `umsp client update <name>` 修改：

- `--expires-in 30d` — 到期後拒絕這把金鑰（`--no-expiry` 會拿掉它）。
- `--max-concurrency 1` — 同時進行的模型呼叫最多 N 個（1-9）（`--no-concurrency-limit`）。
- `--budget-tokens 5000000` — 終身 token 預算（`--reset-usage` / `--no-budget`）。

金鑰不綁定裝置或 IP。仍建議一台裝置一把金鑰：這樣可以按裝置撤銷，`umsp usage by-client` 的數字也更乾淨。
細節見 [docs/configuration.md](docs/configuration.md#client-limits)。

## 設定

`umsp init` 會寫出 `~/.config/umsp/config.toml`。provider、模型與用戶端都由 CLI 管理；只有進階欄位才需要手動編輯。

- 上游金鑰放在 `~/.config/umsp/env`，絕不寫進 `config.toml`；`api_key_env` 只放變數名稱。
- 優先順序：`--config` > `$UMSP_CONFIG` > `~/.config/umsp/config.toml`；`$UMSP_LISTEN`、`$UMSP_STATE_DIR`、`$UMSP_ENV_FILE` 可覆蓋個別路徑。
- 呼叫方只看得到邏輯模型 id。閘道每 12 小時讀取各 provider 的模型清單，`umsp catalog refresh` 則立刻讀取。`allowed_models = ["*"]`（或空清單）會把完整目錄提供給用戶端。

最小的 `~/.config/umsp/config.toml`：

```toml
[server]
listen = "127.0.0.1:3460"
state_dir = "~/.local/share/umsp"

[[providers]]
id = "deepseek"
vendor = "deepseek"                       # 內建目錄；端點與 quirks 都來自它
base_url = "https://api.deepseek.com"
anthropic_base_url = "https://api.deepseek.com/anthropic"
api_key_env = "DEEPSEEK_API_KEY"          # 只寫名稱；值在 env
protocols = ["chat", "responses", "messages"]
quirks = "deepseek"

[[models]]
id = "deepseek-v4.1-flash"                # 呼叫方只認這個邏輯 id
aliases = ["deepseek-flash"]
context_length = 1048000
max_completion_tokens = 128000
capabilities = ["text", "vision", "tools", "reasoning"]
backends = [{ provider = "deepseek", upstream = "deepseek-flash" }]

[[clients]]
name = "hermes"
key_hash = "sha256:..."                   # 由 `umsp client add` 寫入
key_prefix = "umsp_ab12cd34"
allowed_models = ["*"]
```

完整 schema 與 CLI 參考：[docs/configuration.md](docs/configuration.md)。

## 常用命令

```bash
umsp provider list|add|remove|test      # 上游實例；add 使用內建廠商目錄
umsp login|logout <provider>            # OAuth 工作階段（Grok、ChatGPT）
umsp model list|add|remove              # 邏輯模型與別名
umsp model backend add|remove           # 掛上或卸下後端
umsp client list|add|remove|rotate      # 用戶端金鑰與限額
umsp env list|set|unset                 # 上游金鑰，遮罩顯示
umsp usage summary|by-model|by-client|by-provider|prune
umsp usage history                     # 全生命週期合計（小時封存）
umsp doctor [--online]                  # 診斷；--online 會花少量 token
```

每個子命令都支援 `--json`。

## HTTP 端點

| 方法 | 路徑 | 鑑權 | 用途 |
|---|---|---|---|
| GET | `/healthz` | 否 | 狀態、熔斷狀態、最新用量 |
| GET | `/metrics` | 否 | Prometheus 文字，僅回環 |
| GET | `/v1/models` | 是 | 邏輯模型登錄表 |
| POST | `/v1/chat/completions` | 是 | Chat Completions，串流與非串流 |
| POST | `/v1/responses` | 是 | Responses，串流與非串流 |
| POST | `/v1/messages` | 是 | Anthropic Messages，串流與非串流 |
| POST | `/v1/messages/count_tokens` | 是 | 後端支援時代理 |
| HEAD | `/api/hello` | 否 | Claude Code 連線預熱 |

## 訂閱

Grok 與 ChatGPT 使用 OAuth 工作階段而非 API 金鑰；每個 provider id 都有自己的工作階段檔。

```bash
umsp provider add --vendor grok && umsp login grok
umsp provider add --vendor chatgpt && umsp login chatgpt
```

ChatGPT 登入結果以終端機為準。舊工作階段僅在終端機提示時執行 `umsp login chatgpt --bind-legacy`，並選擇原帳號。

Grok 是 CLI 代理的訂閱整合，不是官方 API：它可能不經通知就壞掉，也可能違反 xAI 的服務條款，包括停用帳號。只在你願意承擔風險的帳號上使用。ChatGPT 走 Sign in with ChatGPT（在 `127.0.0.1` 上做 PKCE）。細節見 [docs/model-routing.md](docs/model-routing.md)。

## 文件

| 文件 | 內容 |
|---|---|
| [docs/configuration.md](docs/configuration.md) | 設定 schema、CLI 參考、provider/model/client 流程 |
| [docs/operations.md](docs/operations.md) | 端點、指標、帳本、退出碼、systemd、排錯 |
| [docs/protocols.md](docs/protocols.md) | 各上游 quirks、容錯切換、透明性、SSE、Responses、Messages |
| [docs/model-routing.md](docs/model-routing.md) | 邏輯模型、後端、容量等級、釘選、Grok 額度 |
| [docs/protocol-matrix.md](docs/protocol-matrix.md) | 跨協議翻譯矩陣與有損欄位 |
| [docs/quirks.md](docs/quirks.md) | 上游 quirk 目錄 |
| [CONTRIBUTING.md](CONTRIBUTING.md) / [SECURITY.md](SECURITY.md) | 開發規範 / 漏洞回報 |

## 開發

```bash
make check          # fmt + clippy -D warnings + 測試 + 僅英文語言檢查
./scripts/build-musl.sh
```

倉庫只允許英文（`AGENTS.md`）；本頁的本地化版本放在 `README.<tag>.md`。

## License

[MIT](LICENSE) © 2026 YiLongMusk
