# UMSP — Universal Model Service Provider

[![CI](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml/badge.svg)](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.88+-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[Deutsch](README.de.md) | [English](README.md) | [Español](README.es.md) | [Français](README.fr.md) | [日本語](README.ja.md) | 한국어 | [Português](README.pt.md) | [Русский](README.ru.md) | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md)

**단일 바이너리, 루프백 전용** AI 게이트웨이입니다. 하나의 포트에서 OpenAI Chat Completions,
OpenAI Responses, Anthropic Messages를 노출하고, 각 요청을 업스트림으로 전달하며,
백엔드가 호출자의 프로토콜을 말하지 못하면 프로토콜 간을 번역합니다. UI,
데이터베이스, Redis, Docker는 없습니다.

## 내장 벤더

`umsp vendor list`는 아래 카탈로그를 출력합니다. `provider add --vendor <id>`는 벤더 하나를
독립적인 provider 인스턴스로 만듭니다. 같은 벤더를 두 번 추가하면 `deepseek`와
`deepseek-2`가 되고, 각자 고유한 키와 OAuth 세션을 가집니다.

<table>
  <thead>
    <tr><th width="180">공급자</th><th>프로토콜</th><th>인증</th><th>비고</th></tr>
  </thead>
  <tbody>
    <tr><td><img src="docs/assets/open-design.png" width="18" height="18" align="absmiddle" alt="OpenDesign">&nbsp;OpenDesign</td><td>Chat · Responses · Messages</td><td>API 키</td><td>OpenAI 호환 리셀러</td></tr>
    <tr><td><img src="docs/assets/deepseek.png" width="18" height="18" align="absmiddle" alt="DeepSeek">&nbsp;DeepSeek</td><td>Chat · Responses · Messages</td><td>API 키</td><td>공식 API</td></tr>
    <tr><td><img src="docs/assets/grok.png" width="18" height="18" align="absmiddle" alt="Grok">&nbsp;Grok</td><td>Responses</td><td>OAuth(디바이스 코드)</td><td>구독, 실험적</td></tr>
    <tr><td><img src="docs/assets/chatgpt.png" width="18" height="18" align="absmiddle" alt="ChatGPT">&nbsp;ChatGPT</td><td>Responses</td><td>OAuth(PKCE)</td><td>ChatGPT 요금제</td></tr>
    <tr><td><img src="docs/assets/openai.png" width="18" height="18" align="absmiddle" alt="OpenAI">&nbsp;OpenAI</td><td>Chat · Responses</td><td>API 키</td><td>Platform API 키</td></tr>
    <tr><td><img src="docs/assets/anthropic.png" width="18" height="18" align="absmiddle" alt="Anthropic">&nbsp;Anthropic</td><td>Messages</td><td>API 키</td><td>공식 Messages API</td></tr>
    <tr><td><img src="docs/assets/qwen-token-plan.png" width="18" height="18" align="absmiddle" alt="Qwen Token Plan">&nbsp;Qwen&nbsp;Token&nbsp;Plan</td><td>Chat · Responses · Messages</td><td>API 키</td><td>Token Plan 콘솔</td></tr>
    <tr><td><img src="docs/assets/opencode-go.png" width="18" height="18" align="absmiddle" alt="OpenCode Go">&nbsp;OpenCode&nbsp;Go</td><td>Chat · Responses · Messages</td><td>API 키</td><td>구독, 할당량 API 없음</td></tr>
    <tr><td><img src="docs/assets/command-code.png" width="18" height="18" align="absmiddle" alt="Command Code">&nbsp;Command&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API 키</td><td>Provider API(GOAT 이상)</td></tr>
    <tr><td><img src="docs/assets/openrouter.png" width="18" height="18" align="absmiddle" alt="OpenRouter">&nbsp;OpenRouter</td><td>Chat · Responses · Messages</td><td>API 키</td><td>애그리게이터</td></tr>
    <tr><td><img src="docs/assets/radius.png" width="18" height="18" align="absmiddle" alt="Radius">&nbsp;Radius</td><td>Pi 네이티브</td><td>API 키</td><td>Pi 네이티브 게이트웨이(pi-messages)</td></tr>
    <tr><td><img src="docs/assets/kimi-code.png" width="18" height="18" align="absmiddle" alt="Kimi Code">&nbsp;Kimi&nbsp;Code</td><td>Chat · Responses · Messages</td><td>API 키</td><td>구독, 할당량 API</td></tr>
    <tr><td><img src="docs/assets/minimax.png" width="18" height="18" align="absmiddle" alt="MiniMax">&nbsp;MiniMax</td><td>Chat · Messages</td><td>API 키</td><td>구독, 할당량 API</td></tr>
    <tr><td><img src="docs/assets/stepfun.png" width="18" height="18" align="absmiddle" alt="StepFun">&nbsp;StepFun</td><td>Chat · Messages</td><td>API 키</td><td>구독, 정적 모델</td></tr>
    <tr><td><img src="docs/assets/mimo.png" width="18" height="18" align="absmiddle" alt="Xiaomi MiMo">&nbsp;Xiaomi&nbsp;MiMo</td><td>Chat · Responses · Messages</td><td>API 키</td><td>구독, 할당량 API</td></tr>
    <tr><td><img src="docs/assets/zhipu.png" width="18" height="18" align="absmiddle" alt="Zhipu GLM">&nbsp;Zhipu&nbsp;GLM</td><td>Chat · Responses · Messages</td><td>API 키</td><td>구독, 할당량 API</td></tr>
  </tbody>
</table>

카탈로그에 없는 provider는 `provider add --base-url URL --protocols chat,responses`로 추가하며
`vendor = "custom"`으로 저장됩니다.

## 빠른 시작

### 설치

릴리스 패키지(서버에 Rust 도구 사슬은 필요 없습니다):

```bash
tar -xzf umsp-<version>-x86_64-unknown-linux-musl.tar.gz
sha256sum -c umsp-<version>-x86_64-unknown-linux-musl.tar.gz.sha256
install -Dm755 umsp-<version>-x86_64-unknown-linux-musl/umsp ~/.local/bin/umsp
file ~/.local/bin/umsp                   # static-pie 링크
```

태그를 달면 서명된 아카이브가 게시됩니다. [`umsp.pub`](umsp.pub)(minisign)으로 검증하세요. 설치는
직접 하면 됩니다. 저장소는 호스트 접근 권한이 없습니다. 자세한 내용은
[릴리스 설치](docs/operations.md#installing-a-release)를 보세요.

### 소스에서 빌드

```bash
sudo apt-get install -y musl-tools
rustup target add x86_64-unknown-linux-musl
git clone https://github.com/yilong-musk/umsp.git && cd umsp
./scripts/build-musl.sh                  # 출력은 dist/
```

### 실행

```bash
umsp init                                # config.toml, env(0600), 상태 디렉터리
$EDITOR ~/.config/umsp/env               # 업스트림 키 추가. 예: DEEPSEEK_API_KEY=...
umsp client add --name default           # 클라이언트 키를 한 번만 출력 (umsp_...)
umsp check --json                        # 초록이어야 함
umsp serve                               # {"event":"ready",...}를 출력
```

`umsp init`은 OpenDesign과 DeepSeek이 포함된 동작하는 설정을 작성합니다. 벤더를 더 추가하려면
`umsp provider add --vendor <id>`를 쓰세요.

### 첫 요청

```bash
export UMSP_API_KEY=umsp_xxx
curl -s http://127.0.0.1:3460/v1/models -H "x-api-key: $UMSP_API_KEY" | jq

curl -s http://127.0.0.1:3460/v1/chat/completions \
  -H "x-api-key: $UMSP_API_KEY" -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"Reply with only: OK"}]}' | jq
```

`Authorization: Bearer ***`는 `x-api-key`와 같습니다.

### 클라이언트 키와 한도

각 키는 선택적인 한도를 가질 수 있으며, 설정하지 않으면 무제한입니다. 한도는
`umsp client add`에서 설정하고 `umsp client update <name>`으로 변경합니다:

- `--expires-in 30d` — 그 이후에는 키를 거절합니다(`--no-expiry`가 제거합니다).
- `--max-concurrency 1` — 동시에 진행 중인 모델 호출은 최대 N개(1-9)입니다(`--no-concurrency-limit`).
- `--budget-tokens 5000000` — 평생 token 예산(`--reset-usage` / `--no-budget`).

키는 장치나 IP에 묶이지 않습니다. 그래도 장치마다 키 하나를 권장합니다. 장치별 폐기와
더 깔끔한 `umsp usage by-client` 수치를 얻을 수 있습니다.
자세한 내용: [docs/configuration.md](docs/configuration.md#client-limits).

## 설정

`umsp init`은 `~/.config/umsp/config.toml`을 작성합니다. provider, 모델, 클라이언트는
CLI에서 관리하며, 손으로 편집하는 것은 고급 필드에만 필요합니다.

- 업스트림 키는 `~/.config/umsp/env`에 있으며 `config.toml`에는 절대 넣지 않습니다. `api_key_env`에는
  변수 이름만 둡니다.
- 우선순위: `--config` > `$UMSP_CONFIG` > `~/.config/umsp/config.toml`.
  `$UMSP_LISTEN`, `$UMSP_STATE_DIR`, `$UMSP_ENV_FILE`은 개별 경로를 덮습니다.
- 호출자는 논리 모델 id만 봅니다. 게이트웨이는 12시간마다 각 provider의 모델 목록을 읽고,
  `umsp catalog refresh`는 즉시 읽습니다. `allowed_models = ["*"]`(또는
  빈 목록)은 클라이언트에 전체 카탈로그를 노출합니다.

최소 `~/.config/umsp/config.toml`:

```toml
[server]
listen = "127.0.0.1:3460"
state_dir = "~/.local/share/umsp"

[[providers]]
id = "deepseek"
vendor = "deepseek"                       # 내장 카탈로그. 엔드포인트와 quirks는 여기서
base_url = "https://api.deepseek.com"
anthropic_base_url = "https://api.deepseek.com/anthropic"
api_key_env = "DEEPSEEK_API_KEY"          # 이름만. 값은 env에
protocols = ["chat", "responses", "messages"]
quirks = "deepseek"

[[models]]
id = "deepseek-v4.1-flash"                # 호출자가 아는 것은 이 논리 id뿐
aliases = ["deepseek-flash"]
context_length = 1048000
max_completion_tokens = 128000
capabilities = ["text", "vision", "tools", "reasoning"]
backends = [{ provider = "deepseek", upstream = "deepseek-flash" }]

[[clients]]
name = "hermes"
key_hash = "sha256:..."                   # `umsp client add`가 씀
key_prefix = "umsp_ab12cd34"
allowed_models = ["*"]
```

전체 스키마와 CLI 참고: [docs/configuration.md](docs/configuration.md).

## 자주 쓰는 명령

```bash
umsp provider list|add|remove|test      # 업스트림 인스턴스. add는 내장 벤더 카탈로그를 씀
umsp login|logout <provider>            # OAuth 세션 (Grok, ChatGPT)
umsp model list|add|remove              # 논리 모델과 별칭
umsp model backend add|remove           # 백엔드 붙이기/떼기
umsp client list|add|remove|rotate      # 클라이언트 키와 한도
umsp env list|set|unset                 # 업스트림 키, 가림
umsp usage summary|by-model|by-client|by-provider|prune
umsp usage history                     # 시간별 아카이브의 전체 기간 합계
umsp doctor [--online]                  # 진단. --online은 token을 조금 씀
```

모든 하위 명령은 `--json`을 지원합니다.

## HTTP 엔드포인트

| 메서드 | 경로 | 인증 | 용도 |
|---|---|---|---|
| GET | `/healthz` | 아니오 | 상태, 차단기 상태, 신선한 사용량 |
| GET | `/metrics` | 아니오 | Prometheus 텍스트, 루프백만 |
| GET | `/v1/models` | 예 | 논리 모델 등록 |
| POST | `/v1/chat/completions` | 예 | Chat Completions, 스트리밍과 비스트리밍 |
| POST | `/v1/responses` | 예 | Responses, 스트리밍과 비스트리밍 |
| POST | `/v1/messages` | 예 | Anthropic Messages, 스트리밍과 비스트리밍 |
| POST | `/v1/messages/count_tokens` | 예 | 백엔드가 지원하는 곳에서만 프록시 |
| HEAD | `/api/hello` | 아니오 | Claude Code 연결 예열 |

## 구독

Grok과 ChatGPT는 API 키 대신 OAuth 세션을 사용합니다. 모든 provider id는 고유한
세션 파일을 가집니다.

```bash
umsp provider add --vendor grok && umsp login grok
umsp provider add --vendor chatgpt && umsp login chatgpt
```

ChatGPT 로그인 결과는 터미널에서 확인하세요. 이전 세션은 안내가 표시될 때만 원래 계정으로 `umsp login chatgpt --bind-legacy`를 실행하세요.

Grok은 공식 API가 아니라 CLI 프록시 구독 통합입니다. 예고 없이 깨질 수 있고 xAI 서비스
약관을 어길 수 있으며, 계정 정지를 포함합니다. 위험을 감수할 계정에서만 사용하세요. ChatGPT는
Sign in with ChatGPT를 사용합니다(PKCE는
`127.0.0.1`). 자세한 내용: [docs/model-routing.md](docs/model-routing.md).

## 문서

| 문서 | 내용 |
|---|---|
| [docs/configuration.md](docs/configuration.md) | 설정 스키마, CLI 참고, provider/model/client 절차 |
| [docs/operations.md](docs/operations.md) | 엔드포인트, 지표, 원장, 종료 코드, systemd, 문제 해결 |
| [docs/protocols.md](docs/protocols.md) | 업스트림별 quirks, 장애 조치, 투명성, SSE, Responses, Messages |
| [docs/model-routing.md](docs/model-routing.md) | 논리 모델, 백엔드, 용량 등급, 고정, Grok 할당량 |
| [docs/protocol-matrix.md](docs/protocol-matrix.md) | 프로토콜 간 번역 행렬과 손실 필드 |
| [docs/quirks.md](docs/quirks.md) | 업스트림 quirk 목록 |
| [CONTRIBUTING.md](CONTRIBUTING.md) / [SECURITY.md](SECURITY.md) | 개발 규칙 / 취약점 보고 |

## 개발

```bash
make check          # fmt + clippy -D warnings + 테스트 + 영어 전용 언어 검사
./scripts/build-musl.sh
```

저장소는 영어만 허용합니다(`AGENTS.md`). 이 페이지의 번역본은
`README.<tag>.md`에 있습니다.

## License

[MIT](LICENSE) © 2026 YiLongMusk
