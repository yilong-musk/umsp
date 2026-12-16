# UMSP — Universal Model Service Provider

[![CI](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml/badge.svg)](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.88+-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[Deutsch](README.de.md) | [English](README.md) | [Español](README.es.md) | [Français](README.fr.md) | [日本語](README.ja.md) | [한국어](README.ko.md) | [Português](README.pt.md) | [Русский](README.ru.md) | 简体中文 | [繁體中文](README.zh-TW.md)

**单二进制、只监听回环地址**的 AI 网关。一个端口同时提供 OpenAI Chat Completions、OpenAI
Responses、Anthropic Messages 和 Pi 原生 `pi-messages`，把每个请求转发给上游，后端不会说调用方的协议时就做
协议翻译。没有 UI、数据库、Redis、Docker。

## 内置厂商

`umsp vendor list` 打印下面的目录。`provider add --vendor <id>` 会把一个厂商变成独立的
provider 实例：同一厂商添加两次会得到 `deepseek` 和 `deepseek-2`，各自有独立的密钥和
OAuth 会话。

<table>
  <thead>
    <tr><th width="180">提供商</th><th>协议</th><th>认证</th><th>说明</th></tr>
  </thead>
  <tbody>
    <tr><td><img src="docs/assets/open-design.png" width="18" height="18" align="absmiddle" alt="OpenDesign">&nbsp;OpenDesign</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>OpenAI 兼容转售商</td></tr>
    <tr><td><img src="docs/assets/deepseek.png" width="18" height="18" align="absmiddle" alt="DeepSeek">&nbsp;DeepSeek</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>官方 API</td></tr>
    <tr><td><img src="docs/assets/grok.png" width="18" height="18" align="absmiddle" alt="Grok">&nbsp;Grok</td><td>Responses</td><td>OAuth（设备码）</td><td>订阅，实验性</td></tr>
    <tr><td><img src="docs/assets/chatgpt.png" width="18" height="18" align="absmiddle" alt="ChatGPT">&nbsp;ChatGPT</td><td>Responses</td><td>OAuth（PKCE）</td><td>ChatGPT 套餐</td></tr>
    <tr><td><img src="docs/assets/openai.png" width="18" height="18" align="absmiddle" alt="OpenAI">&nbsp;OpenAI</td><td>Chat · Responses</td><td>API 密钥</td><td>Platform API 密钥</td></tr>
    <tr><td><img src="docs/assets/anthropic.png" width="18" height="18" align="absmiddle" alt="Anthropic">&nbsp;Anthropic</td><td>Messages</td><td>API 密钥</td><td>官方 Messages API</td></tr>
    <tr><td><img src="docs/assets/qwen-token-plan.png" width="18" height="18" align="absmiddle" alt="Qwen Token Plan">&nbsp;Qwen&nbsp;Token&nbsp;Plan</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>Token Plan 控制台主机</td></tr>
    <tr><td><img src="docs/assets/opencode-go.png" width="18" height="18" align="absmiddle" alt="OpenCode Go">&nbsp;OpenCode&nbsp;Go</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>订阅，无额度接口</td></tr>
    <tr><td><img src="docs/assets/command-code.png" width="18" height="18" align="absmiddle" alt="Command Code">&nbsp;Command&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>Provider API（GOAT 及以上）</td></tr>
    <tr><td><img src="docs/assets/openrouter.png" width="18" height="18" align="absmiddle" alt="OpenRouter">&nbsp;OpenRouter</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>聚合器</td></tr>
    <tr><td><img src="docs/assets/radius.png" width="18" height="18" align="absmiddle" alt="Radius">&nbsp;Radius</td><td>Pi 原生</td><td>API 密钥</td><td>Pi 原生网关（pi-messages）</td></tr>
    <tr><td><img src="docs/assets/kimi-code.png" width="18" height="18" align="absmiddle" alt="Kimi Code">&nbsp;Kimi&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>订阅，额度 API</td></tr>
    <tr><td><img src="docs/assets/minimax.png" width="18" height="18" align="absmiddle" alt="MiniMax">&nbsp;MiniMax</td><td>Chat · Messages</td><td>API 密钥</td><td>订阅，额度 API</td></tr>
    <tr><td><img src="docs/assets/stepfun.png" width="18" height="18" align="absmiddle" alt="StepFun">&nbsp;StepFun</td><td>Chat · Messages</td><td>API 密钥</td><td>订阅，模型需手动配置</td></tr>
    <tr><td><img src="docs/assets/mimo.png" width="18" height="18" align="absmiddle" alt="Xiaomi MiMo">&nbsp;Xiaomi&nbsp;MiMo</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>订阅，额度 API</td></tr>
    <tr><td><img src="docs/assets/zhipu.png" width="18" height="18" align="absmiddle" alt="Zhipu GLM">&nbsp;Zhipu&nbsp;GLM</td><td>Chat · Responses · Messages</td><td>API 密钥</td><td>订阅，额度 API</td></tr>
  </tbody>
</table>

目录之外的 provider 用 `provider add --base-url URL --protocols chat,responses` 添加，
保存为 `vendor = "custom"`。

## 快速开始

### 安装

发行包（服务器不需要 Rust 工具链）：

```bash
tar -xzf umsp-<version>-x86_64-unknown-linux-musl.tar.gz
sha256sum -c umsp-<version>-x86_64-unknown-linux-musl.tar.gz.sha256
install -Dm755 umsp-<version>-x86_64-unknown-linux-musl/umsp ~/.local/bin/umsp
file ~/.local/bin/umsp                   # static-pie 链接
```

推送 tag 会发布签名归档；可用 [`umsp.pub`](umsp.pub)（minisign）校验。安装由你自己完成——
仓库不持有任何主机访问权限。见
[安装发布包](docs/operations.md#installing-a-release)。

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

`umsp init` 会写入一份可直接使用的配置，包含 OpenDesign 和 DeepSeek；用
`umsp provider add --vendor <id>` 添加更多厂商。

### 首次请求

```bash
export UMSP_API_KEY=umsp_xxx
curl -s http://127.0.0.1:3460/v1/models -H "x-api-key: $UMSP_API_KEY" | jq

curl -s http://127.0.0.1:3460/v1/chat/completions \
  -H "x-api-key: $UMSP_API_KEY" -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"Reply with only: OK"}]}' | jq
```

`Authorization: Bearer ***` 与 `x-api-key` 等价。

### 客户端密钥与限额

每个密钥可带可选限额，不设即不限。在 `umsp client add` 时设置，之后用
`umsp client update <name>` 修改：

- `--expires-in 30d`：到期后拒绝该 key（`--no-expiry` 取消）。
- `--max-concurrency 1`：同时进行的模型调用最多 N 个（1-9）（`--no-concurrency-limit`）。
- `--budget-tokens 5000000`：终身 token 预算（`--reset-usage` / `--no-budget`）。

密钥不绑定设备或 IP。仍建议按设备各发一个密钥：这样可以按设备单独吊销，
`umsp usage by-client` 的数字也更清晰。
详情：[docs/configuration.md](docs/configuration.md#client-limits)。

## 配置

`umsp init` 会写入 `~/.config/umsp/config.toml`。provider、模型和客户端都通过 CLI
管理；只有高级字段才需要手工编辑。

- 上游密钥放在 `~/.config/umsp/env`，绝不写进 `config.toml`；`api_key_env` 只保存变量名。
- 优先级：`--config` > `$UMSP_CONFIG` > `~/.config/umsp/config.toml`；
  `$UMSP_LISTEN`、`$UMSP_STATE_DIR`、`$UMSP_ENV_FILE` 可覆盖单项。
- 调用方只能看到逻辑模型 id。网关每 12 小时读取各 provider 的模型列表，
  `umsp catalog refresh` 会立即读取。`allowed_models = ["*"]`（或空列表）
  会把完整目录暴露给客户端。

最小 `~/.config/umsp/config.toml`：

```toml
[server]
listen = "127.0.0.1:3460"
state_dir = "~/.local/share/umsp"

[[providers]]
id = "deepseek"
vendor = "deepseek"                       # 内置目录；端点和 quirks 来自它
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
backends = [{ provider = "deepseek", upstream = "deepseek-flash" }]

[[clients]]
name = "hermes"
key_hash = "sha256:..."                   # 由 `umsp client add` 写入
key_prefix = "umsp_ab12cd34"
allowed_models = ["*"]
```

完整 schema 与 CLI 参考：[docs/configuration.md](docs/configuration.md)。

## 常用命令

```bash
umsp provider list|add|remove|test      # 上游实例；add 使用内置厂商目录
umsp login|logout <provider>            # OAuth 会话（Grok、ChatGPT）
umsp model list|add|remove              # 逻辑模型与别名
umsp model backend add|remove           # 挂接/脱离后端
umsp client list|add|remove|rotate      # 客户端 key 与限额
umsp env list|set|unset                 # 上游密钥，掩码显示
umsp usage summary|by-model|by-client|by-provider|prune
umsp usage history                     # 全生命周期合计（小时归档）
umsp doctor [--online]                  # 诊断；--online 会花少量 token
```

所有子命令都支持 `--json`。

## HTTP 端点

| 方法 | 路径 | 鉴权 | 用途 |
|---|---|---|---|
| GET | `/healthz` | 否 | 状态、熔断状态、fresh 用量 |
| GET | `/metrics` | 否 | Prometheus 文本，仅回环 |
| GET | `/v1/models` | 是 | 逻辑模型注册表 |
| POST | `/v1/chat/completions` | 是 | Chat Completions，流式/非流式 |
| POST | `/v1/responses` | 是 | Responses，流式/非流式 |
| POST | `/v1/messages` | 是 | Anthropic Messages，流式/非流式 |
| POST | `/v1/pi/messages` | 是 | Pi 原生 `pi-messages`；始终 SSE，需在客户端 key 上显式授予 `pi` |
| POST | `/v1/messages/count_tokens` | 是 | 后端支持时代理 |
| HEAD | `/api/hello` | 否 | Claude Code 连接预热 |

## 订阅

Grok 和 ChatGPT 使用 OAuth 会话而不是 API 密钥；每个 provider id 都有自己的
会话文件。

```bash
umsp provider add --vendor grok && umsp login grok
umsp provider add --vendor chatgpt && umsp login chatgpt
```

ChatGPT 登录结果以终端为准。旧会话仅在终端提示时执行 `umsp login chatgpt --bind-legacy`，并选择原账号。

Grok 是 CLI 代理的订阅集成，不是官方 API：它可能随时失效，也可能违反 xAI 的服务条款，
包括账号被封。只在你愿意承担风险的账号上使用。ChatGPT 使用 Sign in with ChatGPT
（在 `127.0.0.1` 上做 PKCE）。详情见
[docs/model-routing.md](docs/model-routing.md)。

## 文档

| 文档 | 内容 |
|---|---|
| [docs/configuration.md](docs/configuration.md) | 配置 schema、CLI 参考、provider/model/client 流程 |
| [docs/operations.md](docs/operations.md) | 端点、指标、账本、退出码、systemd、排障 |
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

仓库正文只允许英文（`AGENTS.md`）；本页的本地化副本位于
`README.<tag>.md`。

## License

[MIT](LICENSE) © 2026 YiLongMusk
