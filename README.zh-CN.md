# UMSP — Universal Model Service Provider

[![CI](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml/badge.svg)](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.85+-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[Deutsch](README.de.md) | [English](README.md) | [Español](README.es.md) | [Français](README.fr.md) | [日本語](README.ja.md) | [한국어](README.ko.md) | [Português](README.pt.md) | [Русский](README.ru.md) | 简体中文 | [繁體中文](README.zh-TW.md)

**单二进制、只监听回环地址**的 AI 网关：一个端口同时提供 OpenAI Chat Completions、OpenAI
Responses 和 Anthropic Messages；上游支持同一协议就原样转发，不支持就做协议翻译。没有 UI、
数据库、Redis、Docker。

- 一个 `umsp` 二进制；配置 `~/.config/umsp/config.toml`，密钥 `~/.config/umsp/env`（0600），
  JSONL 请求账本 `~/.local/share/umsp/`
- 逻辑模型：调用方只认一个模型 id；每个模型有一组有序 `backends`
- 容量感知选路：有 fresh 用量（U）优先，其次无数据（X），最后只有余额（B）；成功服务后 pin 5 分钟，连续再次选中同一 provider 时依次升到 30 分钟、1 小时、6 小时封顶；失败则回到 5 分钟
- 按 provider 熔断、DeepSeek 余额健康检查、Grok 周额度轮询。千问 Token Plan 两者都没有，归入 X。
- 对客户端隐藏 provider；上游错误统一映射为中性网关错误

## 内置厂商

`umsp vendor list` 打印下面的目录。`provider add --vendor <id>` 会把一个厂商变成独立的 provider 实例：同一厂商添加两次会得到 `deepseek` 和 `deepseek-2`，各自的密钥、熔断器和 OAuth 会话互相独立。端点、协议与 quirks 都来自目录。

<table>
  <thead>
    <tr><th width="180">提供商</th><th>协议</th><th>认证</th><th>说明</th></tr>
  </thead>
  <tbody>
    <tr><td><img src="docs/assets/open-design.png" width="18" height="18" align="absmiddle" alt="OpenDesign">&nbsp;OpenDesign</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>OpenAI 兼容转售商</td></tr>
    <tr><td><img src="docs/assets/deepseek.png" width="18" height="18" align="absmiddle" alt="DeepSeek">&nbsp;DeepSeek</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>官方 API</td></tr>
    <tr><td><img src="docs/assets/grok.png" width="18" height="18" align="absmiddle" alt="Grok">&nbsp;Grok</td><td>Responses</td><td>OAuth（设备码）</td><td>订阅，实验性</td></tr>
    <tr><td><img src="docs/assets/chatgpt.png" width="18" height="18" align="absmiddle" alt="ChatGPT">&nbsp;ChatGPT</td><td>Responses</td><td>OAuth（PKCE）</td><td>ChatGPT 套餐</td></tr>
    <tr><td><img src="docs/assets/qwen-token-plan.png" width="18" height="18" align="absmiddle" alt="Qwen Token Plan">&nbsp;Qwen&nbsp;Token&nbsp;Plan</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>Token Plan 控制台主机</td></tr>
    <tr><td><img src="docs/assets/opencode-go.png" width="18" height="18" align="absmiddle" alt="OpenCode Go">&nbsp;OpenCode&nbsp;Go</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>订阅，无额度接口</td></tr>
    <tr><td><img src="docs/assets/command-code.png" width="18" height="18" align="absmiddle" alt="Command Code">&nbsp;Command&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>Provider API（GOAT 及以上）</td></tr>
    <tr><td><img src="docs/assets/openrouter.png" width="18" height="18" align="absmiddle" alt="OpenRouter">&nbsp;OpenRouter</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>聚合器</td></tr>
  </tbody>
</table>

目录之外的 provider 用 `provider add --base-url URL --protocols chat,responses` 添加，保存为 `vendor = "custom"`。


## 快速开始

### 安装

发行包（服务器不需要 Rust 工具链）：

```bash
tar -xzf umsp-<version>-x86_64-unknown-linux-musl.tar.gz
install -Dm755 umsp-<version>-x86_64-unknown-linux-musl/umsp ~/.local/bin/umsp
sha256sum -c umsp-<version>-x86_64-unknown-linux-musl.tar.gz.sha256
file ~/.local/bin/umsp                   # 静态链接
```

推送带注释的 tag `vX.Y.Z`（版本号必须与 `Cargo.toml` 的 `version` 一致）会把上面的归档发布为
GitHub Release（minisign 签名，公钥见 [`umsp.pub`](umsp.pub)）。安装由你自己完成，
仓库不持有任何主机访问权限。
见 [安装发布包](docs/operations.md#installing-a-release)。

### 从源码构建

```bash
sudo apt-get install -y musl-tools
rustup target add x86_64-unknown-linux-musl
git clone https://github.com/yilong-musk/umsp.git && cd umsp
./scripts/build-musl.sh                  # 产物在 dist/
```

### 运行

```bash
umsp init                                # 生成 config.toml、env（0600）和状态目录
$EDITOR ~/.config/umsp/env               # 填上游 key，例如 DEEPSEEK_API_KEY=...
umsp client add --name default           # 只打印一次客户端 key（umsp_...）
umsp check --json                        # 全绿再启动
umsp serve                               # 打印 {"event":"ready",...}
```

另开终端调用：

```bash
export UMSP_API_KEY=umsp_xxx
curl -s http://127.0.0.1:3460/v1/models -H "x-api-key: $UMSP_API_KEY" | jq

curl -s http://127.0.0.1:3460/v1/chat/completions \
  -H "x-api-key: $UMSP_API_KEY" -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"Reply with only: OK"}]}' | jq
```

`Authorization: Bearer ***` 与 `x-api-key` 等价。

### 来源 IP 归属（一 key 多设备）

客户端 key 不按设备或 IP 限制。网关只把每次请求的来源 IP 记进账本，便于同一把 key 被多台机器使用时追溯，而不会把它锁在某台设备上。

- 经反向代理时，归属 IP 取可信回环代理写入的 `X-Forwarded-For` 最右一条，客户端伪造的条目被忽略；本机（回环）调用方记为 `127.0.0.1`。
- 仍建议按设备各发一把 key：单独吊销更干净，`umsp usage by-client` 也更好读。
- 账本行带 `client_ip`（见 `docs/operations.md`）；鉴权、路由、限额都不依赖它。

### 客户端限额

每把 key 可带可选限额，不设即不限。在 `umsp client add` 时设置，之后用 `umsp client update <name>` 修改：

- `--expires-in 30d`：到期后请求被拒绝，返回 `401 key_expired`（`update` 用 `--no-expiry` 取消过期）。
- `--max-concurrency 1`：同时进行的模型调用最多 N 个（1-9），超出返回 `429 concurrency_limit`（`--no-concurrency-limit` 取消限制）。
- `--budget-tokens 5000000`：终身 token 预算。每次调用先预扣输出上限（请求未设上限时按模型默认值），放不下就返回 `403 budget_exhausted`；调用结束后按实际用量扣减（`update` 用 `--reset-usage` 清零、`--no-budget` 取消）。

详见 [docs/configuration.md](docs/configuration.md#client-limits)。

## 配置

最小 `~/.config/umsp/config.toml`：

```toml
[server]
listen = "127.0.0.1:3460"
state_dir = "~/.local/share/umsp"

[[providers]]
id = "deepseek"
vendor = "deepseek"                       # 内置目录；端点和 quirks 由目录决定
base_url = "https://api.deepseek.com"
anthropic_base_url = "https://api.deepseek.com/anthropic"
api_key_env = "DEEPSEEK_API_KEY"          # 只写变量名，值在 env 文件
protocols = ["chat", "responses", "messages"]
quirks = "deepseek"

[[models]]
id = "deepseek-v4.1-flash"                # 调用方只认这个逻辑 id
aliases = ["deepseek-flash"]
context_length = 1048000
max_completion_tokens = 128000
capabilities = ["text", "vision", "tools", "reasoning"]
backends = [
  { provider = "deepseek", upstream = "deepseek-flash" },
]

[[clients]]
name = "hermes"
key_hash = "sha256:..."                   # 由 `umsp client add` 写入
key_prefix = "umsp_ab12cd34"
allowed_models = ["*"]
allowed_protocols = ["chat", "responses", "messages"]
```

- 上游密钥只放 `env`，`config.toml` 只写 `api_key_env` 变量名
- 优先级：`--config` > `$UMSP_CONFIG` > `~/.config/umsp/config.toml`；
  `$UMSP_LISTEN`、`$UMSP_STATE_DIR`、`$UMSP_ENV_FILE` 可覆盖单项
- `/v1/models` 一个逻辑模型一条，不暴露 provider。网关每 12 小时读取各 provider
  的模型列表并按 id 去重，列表里带的上下文、输出上限、显示名和能力直接采用，包括
  上游给出的每一档上下文；只有一档时 `context_length` 就是它，有多档时取最大的那档。
  上游没给的字段先用文档里的缺省值补，缺省值不会盖掉上游已经给的值。手写
  `[[models]]` 只补这之后仍空着的字段。`umsp catalog refresh` 立刻重读。
  `allowed_models = ["*"]`（或留空）才会把这份完整列表给调用方。
- `provider add --vendor ID` 走内置目录，每次添加分配独立 id。目录之外的端点用
  `provider add --base-url URL --protocols chat,responses` 添加（可选
  `--anthropic-base-url`、`--quirks`）：id 默认取主机名第一段（`api.example.com` →
  `example`），密钥变量为 `EXAMPLE_API_KEY`，条目里写 `vendor = "custom"`。
  没有 vendor 的 provider 会被拒绝（`provider_vendor_missing`）。

完整 schema、provider/model/client 管理与全部 CLI 示例见
[docs/configuration.md](docs/configuration.md)（英文）。

## 常用命令

```bash
umsp provider list|add|remove|test      # 上游实例；add 使用内置厂商目录
umsp login|logout grok                  # 每个 provider 独立的 Grok 设备码登录
umsp model list|add|remove              # 逻辑模型与别名
umsp model backend add|remove           # 增删后端（--first 提到最前）
umsp client list|add|remove|rotate          # 客户端 key（只存 SHA-256）+ 限额
umsp usage by-client                        # 按 key 的账本用量
umsp env list|set|unset                 # 上游密钥，掩码显示
umsp usage summary|by-model|prune       # 查询请求账本
umsp doctor [--online]                  # 诊断；--online 会花少量 token
```

所有子命令都支持 `--json`。完整子命令表见 [docs/configuration.md](docs/configuration.md)。

## HTTP 端点

| 方法 | 路径 | 鉴权 | 用途 |
|---|---|---|---|
| GET | `/healthz` | 否 | 熔断、失败、最近状态与 fresh `usage` 快照 |
| GET | `/metrics` | 否 | Prometheus 文本，内存聚合，仅回环 |
| GET | `/v1/models` | 是 | 逻辑模型注册表（平铺元数据 + `meta` 信封） |
| POST | `/v1/chat/completions` | 是 | Chat Completions，流式/非流式 |
| POST | `/v1/responses` | 是 | Responses，流式/非流式 |
| POST | `/v1/messages` | 是 | Anthropic Messages，流式/非流式 |
| POST | `/v1/messages/count_tokens` | 是 | 后端支持时真代理 |
| HEAD | `/api/hello` | 否 | Claude Code 连接预热 |

端点细节、错误映射、指标、账本字段、systemd、退出码与排障见
[docs/operations.md](docs/operations.md)（英文）。

## Grok 订阅

`umsp provider add --vendor grok` 创建一个由设备码 OAuth 会话支撑的 provider，会话文件在
`{config_dir}/sessions/<id>.json`。`umsp provider add --vendor chatgpt` 走 Sign in with
ChatGPT（`127.0.0.1` 上做 PKCE，用量打在 `https://api.openai.com/v1/responses`，
`store: false` 且必须流式）。两种授权都不是 API key，两份会话也绝不共用 refresh token。
`umsp login <id>` 让一个 provider 登录；`umsp logout <id>` 只删除那一个文件。

> **实验性 / 账号风险。** Grok 走公开 CLI OAuth client 与 `cli-chat-proxy` 订阅端点，不是 xAI
> 官方 API 集成：接口可能随时变化，也可能违反 xAI 服务条款（包括封号）。只在你愿意承担风险的
> 账号上使用。

网关会发送必需的 `x-grok-client-version`；xAI 提高最低版本时，用 `UMSP_GROK_CLI_VERSION`
覆盖。周额度从 billing 接口读取，不来自短周期的 `x-ratelimit-*` 响应头。细节见
[docs/model-routing.md](docs/model-routing.md)（英文）。

## 千问 Token Plan

`umsp provider add --vendor qwen-token-plan` 使用订阅后台显示的千问 Token Plan
（`token-plan.maas.qianwenaiapi.com`），不是按量付费的 DashScope，也不是海外的
`qwencloudapi.com`。`sk-` 开头的通用 Key 或 DashScope 域名不会扣这份套餐。
Chat 走 `https://token-plan.maas.qianwenaiapi.com/compatible-mode/v1`，
Responses 走 `https://token-plan.maas.qianwenaiapi.com/compatible-mode/v1/responses`，
Messages 走 `https://token-plan.maas.qianwenaiapi.com/apps/anthropic`。
密钥变量是 `QWEN_TOKEN_PLAN_API_KEY`。该套餐限定在交互式客户端。
旧的华北 2 域名 `token-plan.cn-beijing.maas.aliyuncs.com` 目前仍可应答，但不是后台给出的地址。

## OpenCode Go

`umsp provider add --vendor opencode-go` 走 OpenCode Go 订阅地址
`https://opencode.ai/inference/go`，不是按量地址，也没有免费模型（免费模型在 OpenCode 外面会 403）。
密钥是控制台的 API key，变量名 `OPENCODE_GO_API_KEY`。Chat 和 Responses 用 OpenAI 那条，
Messages 用 `https://opencode.ai/inference/go/anthropic`。每个请求带 `User-Agent: umsp/<version>`
和 `x-opencode-session`。客户端自己带了这个头就沿用，否则用模型和第一条消息算出一个稳定会话号。
Go 没有余额或剩余额度接口，所以这家按「没有用量快照」排序。

## Command Code

`umsp provider add --vendor command-code` 走 Provider API
`https://api.commandcode.ai/provider/v1`。每月 $1 的 Go 套餐没有这个 API。
GOAT、Pro、Max、Team 和 Provider 套餐有。密钥在 Studio 里生成，变量名
`COMMAND_CODE_API_KEY`。Chat、Responses、Messages 共用这个地址。模型列表里的
`supported_endpoints` 决定这条后端能打哪种协议。Claude 只有 Messages，
所以 Chat 客户端会被翻译到 `/messages`，而不是直接打 Chat 被上游拒绝。

## OpenRouter

`umsp provider add --vendor openrouter` 走 `https://openrouter.ai/api/v1`，密钥变量名
`OPENROUTER_API_KEY`。Chat、Responses、Messages 共用这个主机；Messages 在
`https://openrouter.ai/api` 下（即 `/api/v1/messages`）。模型 id 保留 OpenRouter 的
`作者/模型` 形式。每条模型列表行都带 `endpoints`，所以不支持某种协议的模型会被翻译到
另一种协议，而不是打到错误的路径。Responses 是无状态的：上游对 `store: true` 和
`previous_response_id` 直接返回 400。可选的 `HTTP-Referer` / `X-Title` 归属头不会发送。

## 文档

| 文档 | 内容 |
|---|---|
| [docs/configuration.md](docs/configuration.md) | 配置 schema、CLI 参考、provider/model/client 流程 |
| [docs/operations.md](docs/operations.md) | 端点、指标、账本、退出码、systemd、排障、测量 |
| [docs/protocols.md](docs/protocols.md) | 各上游 quirks、切换、透明性、SSE、Responses、Messages |
| [docs/model-routing.md](docs/model-routing.md) | 逻辑模型、后端、容量分类、pin、Grok 额度 |
| [docs/protocol-matrix.md](docs/protocol-matrix.md) | 跨协议翻译矩阵与有损字段 |
| [docs/quirks.md](docs/quirks.md) | 上游 quirk 目录 |
| [CONTRIBUTING.md](CONTRIBUTING.md) / [SECURITY.md](SECURITY.md) | 开发规范 / 漏洞报告 |

## 开发

```bash
make check          # fmt + clippy -D warnings + 测试 + 英文检查
./scripts/build-musl.sh
```

仓库正文只允许英文（`AGENTS.md`）。本页的其它译文：`README.de.md`、`README.es.md`、`README.fr.md`、`README.ja.md`、`README.ko.md`、`README.pt.md`、`README.ru.md`、`README.zh-TW.md`。`docs/internal/` 里的
里程碑验收快照是历史记录，不代表当前行为。

## License

[MIT](LICENSE) © 2026 YiLongMusk
