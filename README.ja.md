# UMSP — Universal Model Service Provider

[![CI](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml/badge.svg)](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.88+-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[Deutsch](README.de.md) | [English](README.md) | [Español](README.es.md) | [Français](README.fr.md) | 日本語 | [한국어](README.ko.md) | [Português](README.pt.md) | [Русский](README.ru.md) | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md)

**単一バイナリで、ループバックだけ**の AI ゲートウェイです。一つのポートで OpenAI Chat Completions、OpenAI Responses、Anthropic Messages を公開し、各リクエストを上流へ転送します。バックエンドが呼び出し側のプロトコルを話せないときは、プロトコル間を翻訳します。UI、データベース、Redis、Docker はありません。

## 組み込みベンダー

`umsp vendor list` は以下のカタログを表示します。`provider add --vendor <id>` はベンダーを独立した provider インスタンスにします。同じベンダーを 2 回追加すると `deepseek` と `deepseek-2` になり、それぞれ独自の鍵と OAuth セッションを持ちます。

<table>
  <thead>
    <tr><th width="180">プロバイダー</th><th>プロトコル</th><th>認証</th><th>備考</th></tr>
  </thead>
  <tbody>
    <tr><td><img src="docs/assets/open-design.png" width="18" height="18" align="absmiddle" alt="OpenDesign">&nbsp;OpenDesign</td><td>Chat · Responses · Messages</td><td>API キー</td><td>OpenAI 互換リセラー</td></tr>
    <tr><td><img src="docs/assets/deepseek.png" width="18" height="18" align="absmiddle" alt="DeepSeek">&nbsp;DeepSeek</td><td>Chat · Responses · Messages</td><td>API キー</td><td>公式 API</td></tr>
    <tr><td><img src="docs/assets/grok.png" width="18" height="18" align="absmiddle" alt="Grok">&nbsp;Grok</td><td>Responses</td><td>OAuth（デバイスコード）</td><td>サブスクリプション（実験的）</td></tr>
    <tr><td><img src="docs/assets/chatgpt.png" width="18" height="18" align="absmiddle" alt="ChatGPT">&nbsp;ChatGPT</td><td>Responses</td><td>OAuth（PKCE）</td><td>ChatGPT プラン</td></tr>
    <tr><td><img src="docs/assets/openai.png" width="18" height="18" align="absmiddle" alt="OpenAI">&nbsp;OpenAI</td><td>Chat · Responses</td><td>API キー</td><td>Platform API キー</td></tr>
    <tr><td><img src="docs/assets/anthropic.png" width="18" height="18" align="absmiddle" alt="Anthropic">&nbsp;Anthropic</td><td>Messages</td><td>API キー</td><td>公式 Messages API</td></tr>
    <tr><td><img src="docs/assets/qwen-token-plan.png" width="18" height="18" align="absmiddle" alt="Qwen Token Plan">&nbsp;Qwen&nbsp;Token&nbsp;Plan</td><td>Chat · Responses · Messages</td><td>API キー</td><td>Token Plan コンソール</td></tr>
    <tr><td><img src="docs/assets/opencode-go.png" width="18" height="18" align="absmiddle" alt="OpenCode Go">&nbsp;OpenCode&nbsp;Go</td><td>Chat · Responses · Messages</td><td>API キー</td><td>サブスクリプション、クォータ API なし</td></tr>
    <tr><td><img src="docs/assets/command-code.png" width="18" height="18" align="absmiddle" alt="Command Code">&nbsp;Command&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API キー</td><td>Provider API（GOAT 以上）</td></tr>
    <tr><td><img src="docs/assets/openrouter.png" width="18" height="18" align="absmiddle" alt="OpenRouter">&nbsp;OpenRouter</td><td>Chat · Responses · Messages</td><td>API キー</td><td>アグリゲーター</td></tr>
    <tr><td><img src="docs/assets/radius.png" width="18" height="18" align="absmiddle" alt="Radius">&nbsp;Radius</td><td>Pi ネイティブ</td><td>API キー</td><td>Pi ネイティブゲートウェイ（pi-messages）</td></tr>
    <tr><td><img src="docs/assets/kimi-code.png" width="18" height="18" align="absmiddle" alt="Kimi Code">&nbsp;Kimi&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API キー</td><td>サブスクリプション、クォータAPI</td></tr>
    <tr><td><img src="docs/assets/minimax.png" width="18" height="18" align="absmiddle" alt="MiniMax">&nbsp;MiniMax</td><td>Chat · Messages</td><td>API キー</td><td>サブスクリプション、クォータAPI</td></tr>
    <tr><td><img src="docs/assets/stepfun.png" width="18" height="18" align="absmiddle" alt="StepFun">&nbsp;StepFun</td><td>Chat · Messages</td><td>API キー</td><td>サブスクリプション、静的モデル</td></tr>
    <tr><td><img src="docs/assets/mimo.png" width="18" height="18" align="absmiddle" alt="Xiaomi MiMo">&nbsp;Xiaomi&nbsp;MiMo</td><td>Chat · Responses · Messages</td><td>API キー</td><td>サブスクリプション、クォータAPI</td></tr>
    <tr><td><img src="docs/assets/zhipu.png" width="18" height="18" align="absmiddle" alt="Zhipu GLM">&nbsp;Zhipu&nbsp;GLM</td><td>Chat · Responses · Messages</td><td>API キー</td><td>サブスクリプション、クォータAPI</td></tr>
  </tbody>
</table>

カタログ外の provider は `provider add --base-url URL --protocols chat,responses` で追加し、`vendor = "custom"` として保存されます。

## クイックスタート

### インストール

リリースパッケージ（サーバに Rust ツールチェーンは不要）:

```bash
tar -xzf umsp-<version>-x86_64-unknown-linux-musl.tar.gz
sha256sum -c umsp-<version>-x86_64-unknown-linux-musl.tar.gz.sha256
install -Dm755 umsp-<version>-x86_64-unknown-linux-musl/umsp ~/.local/bin/umsp
file ~/.local/bin/umsp                   # static-pie リンク
```

タグは署名付きアーカイブを公開します。[`umsp.pub`](umsp.pub)（minisign）で検証してください。インストールは自分で行います。リポジトリはホストへのアクセスを持ちません。[リリースのインストール](docs/operations.md#installing-a-release)を参照してください。

### ソースからビルド

```bash
sudo apt-get install -y musl-tools
rustup target add x86_64-unknown-linux-musl
git clone https://github.com/yilong-musk/umsp.git && cd umsp
./scripts/build-musl.sh                  # 出力は dist/
```

### 実行

```bash
umsp init                                # config.toml、env（0600）、状態ディレクトリ
$EDITOR ~/.config/umsp/env               # 上流の鍵を追加。例: DEEPSEEK_API_KEY=...
umsp client add --name default           # クライアント鍵を一度だけ表示（umsp_...）
umsp check --json                        # 緑であること
umsp serve                               # {"event":"ready",...} を表示
```

`umsp init` は OpenDesign と DeepSeek を含む動作する設定を書き出します。ベンダーを増やすには `umsp provider add --vendor <id>` を使います。

### 最初のリクエスト

```bash
export UMSP_API_KEY=umsp_xxx
curl -s http://127.0.0.1:3460/v1/models -H "x-api-key: $UMSP_API_KEY" | jq

curl -s http://127.0.0.1:3460/v1/chat/completions \
  -H "x-api-key: $UMSP_API_KEY" -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"Reply with only: OK"}]}' | jq
```

`Authorization: Bearer ***` は `x-api-key` と同等です。

### クライアント鍵と上限

各鍵には任意の上限を付けられます。未設定は無制限です。`umsp client add` で設定し、`umsp client update <name>` で変更します:

- `--expires-in 30d` — その後は鍵を拒否します（`--no-expiry` で外す）。
- `--max-concurrency 1` — 同時に実行できるモデル呼び出しは最大 N（1-9）です（`--no-concurrency-limit` で解除）。
- `--budget-tokens 5000000` — 生涯の token 予算（`--reset-usage` / `--no-budget`）。

鍵はデバイスや IP に束縛されません。それでもデバイスごとに 1 つの鍵を推奨します。デバイス単位の失効ができ、`umsp usage by-client` の数字も明確になります。詳細: [docs/configuration.md](docs/configuration.md#client-limits)。

## 設定

`umsp init` は `~/.config/umsp/config.toml` を書き出します。provider、model、client は CLI で管理します。手で編集するのは高度なフィールドだけです。

- 上流の鍵は `~/.config/umsp/env` にあり、`config.toml` には決して書きません。`api_key_env` が持つのは変数名だけです。
- 優先順位: `--config` > `$UMSP_CONFIG` > `~/.config/umsp/config.toml`。`$UMSP_LISTEN`、`$UMSP_STATE_DIR`、`$UMSP_ENV_FILE` は個別のパスを上書きします。
- 呼び出し側が見るのは論理モデル id だけです。ゲートウェイは 12 時間ごとに各 provider のモデル一覧を読み、`umsp catalog refresh` は直ちに読み直します。`allowed_models = ["*"]`（または空の一覧）で、そのクライアントに完全なカタログを見せます。

最小の `~/.config/umsp/config.toml`:

```toml
[server]
listen = "127.0.0.1:3460"
state_dir = "~/.local/share/umsp"

[[providers]]
id = "deepseek"
vendor = "deepseek"                       # 内蔵カタログ。エンドポイントと quirks はここから
base_url = "https://api.deepseek.com"
anthropic_base_url = "https://api.deepseek.com/anthropic"
api_key_env = "DEEPSEEK_API_KEY"          # 名前だけ。値は env にある
protocols = ["chat", "responses", "messages"]
quirks = "deepseek"

[[models]]
id = "deepseek-v4.1-flash"                # 呼び出し側が知るのはこの論理 id だけ
aliases = ["deepseek-flash"]
context_length = 1048000
max_completion_tokens = 128000
capabilities = ["text", "vision", "tools", "reasoning"]
backends = [{ provider = "deepseek", upstream = "deepseek-flash" }]

[[clients]]
name = "hermes"
key_hash = "sha256:..."                   # `umsp client add` が書く
key_prefix = "umsp_ab12cd34"
allowed_models = ["*"]
```

完全なスキーマと CLI リファレンス: [docs/configuration.md](docs/configuration.md)。

## よく使うコマンド

```bash
umsp provider list|add|remove|test      # 上流インスタンス。add は内蔵ベンダーカタログを使う
umsp login|logout <provider>            # OAuth セッション（Grok、ChatGPT）
umsp model list|add|remove              # 論理モデルと別名
umsp model backend add|remove           # バックエンドの取り付けと取り外し
umsp client list|add|remove|rotate      # クライアント鍵と上限
umsp env list|set|unset                 # 上流の鍵。マスク表示
umsp usage summary|by-model|by-client|by-provider|prune
umsp usage history                     # 時間別アーカイブからの全期間合計
umsp doctor [--online]                  # 診断。--online は数 token を使う
```

すべてのサブコマンドが `--json` をサポートします。

## HTTP エンドポイント

| メソッド | パス | 認証 | 用途 |
|---|---|---|---|
| GET | `/healthz` | なし | 状態、サーキットの状態、最新の使用量 |
| GET | `/metrics` | なし | Prometheus テキスト、ループバックのみ |
| GET | `/v1/models` | あり | 論理モデルの登録 |
| POST | `/v1/chat/completions` | あり | Chat Completions。ストリーミングと非ストリーミング |
| POST | `/v1/responses` | あり | Responses。ストリーミングと非ストリーミング |
| POST | `/v1/messages` | あり | Anthropic Messages。ストリーミングと非ストリーミング |
| POST | `/v1/messages/count_tokens` | あり | バックエンドが対応している場合はプロキシ |
| HEAD | `/api/hello` | なし | Claude Code の接続ウォームアップ |

## サブスクリプション

Grok と ChatGPT は API 鍵ではなく OAuth セッションを使います。provider id ごとに独自のセッションファイルを持ちます。

```bash
umsp provider add --vendor grok && umsp login grok
umsp provider add --vendor chatgpt && umsp login chatgpt
```

ChatGPT のログイン結果はターミナルで確認してください。旧セッションでは、案内が表示された場合のみ、元のアカウントで `umsp login chatgpt --bind-legacy` を実行してください。

Grok は CLI プロキシのサブスクリプション連携であり、公式 API ではありません。予告なく壊れることがあり、xAI の利用規約に反する可能性があり、アカウント停止を含みます。リスクを受け入れられるアカウントでのみ使ってください。ChatGPT は Sign in with ChatGPT を使います（`127.0.0.1` 上の PKCE）。詳細: [docs/model-routing.md](docs/model-routing.md)。

## ドキュメント

| ドキュメント | 内容 |
|---|---|
| [docs/configuration.md](docs/configuration.md) | 設定スキーマ、CLI リファレンス、provider/model/client のワークフロー |
| [docs/operations.md](docs/operations.md) | エンドポイント、メトリクス、台帳、終了コード、systemd、トラブルシュート |
| [docs/protocols.md](docs/protocols.md) | 上流ごとの quirks、フェイルオーバー、透過性、SSE、Responses、Messages |
| [docs/model-routing.md](docs/model-routing.md) | 論理モデル、バックエンド、容量クラス、ピン留め、Grok の枠 |
| [docs/protocol-matrix.md](docs/protocol-matrix.md) | プロトコル間の翻訳行列と失われるフィールド |
| [docs/quirks.md](docs/quirks.md) | 上流 quirk のカタログ |
| [CONTRIBUTING.md](CONTRIBUTING.md) / [SECURITY.md](SECURITY.md) | 開発ルール / 脆弱性の報告 |

## 開発

```bash
make check          # fmt + clippy -D warnings + テスト + 英語のみの言語チェック
./scripts/build-musl.sh
```

リポジトリは英語のみです（`AGENTS.md`）。このページのローカライズ版は `README.<tag>.md` にあります。

## License

[MIT](LICENSE) © 2026 YiLongMusk
