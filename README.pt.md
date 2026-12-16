# UMSP — Universal Model Service Provider

[![CI](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml/badge.svg)](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.88+-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[Deutsch](README.de.md) | [English](README.md) | [Español](README.es.md) | [Français](README.fr.md) | [日本語](README.ja.md) | [한국어](README.ko.md) | Português | [Русский](README.ru.md) | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md)

Uma porta de IA **de binário único, só em loopback**. Expõe OpenAI Chat Completions, OpenAI
Responses e Anthropic Messages numa única porta, reencaminha cada pedido para uma origem e
traduz entre protocolos quando o backend não fala o protocolo de quem chama. Sem interface,
base de dados, Redis ou Docker.

## Fornecedores integrados

`umsp vendor list` imprime o catálogo abaixo. `provider add --vendor <id>` transforma um fornecedor
numa instância de provider independente: adicionar o mesmo fornecedor duas vezes dá `deepseek` e
`deepseek-2`, cada um com a sua chave e sessão OAuth.

<table>
  <thead>
    <tr><th width="180">Fornecedor</th><th>Protocolos</th><th>Auth</th><th>Notas</th></tr>
  </thead>
  <tbody>
    <tr><td><img src="docs/assets/open-design.png" width="18" height="18" align="absmiddle" alt="OpenDesign">&nbsp;OpenDesign</td><td>Chat · Responses · Messages</td><td>Chave de API</td><td>Revendedor compatível com OpenAI</td></tr>
    <tr><td><img src="docs/assets/deepseek.png" width="18" height="18" align="absmiddle" alt="DeepSeek">&nbsp;DeepSeek</td><td>Chat · Responses · Messages</td><td>Chave de API</td><td>API oficial</td></tr>
    <tr><td><img src="docs/assets/grok.png" width="18" height="18" align="absmiddle" alt="Grok">&nbsp;Grok</td><td>Responses</td><td>OAuth (código de dispositivo)</td><td>Assinatura, experimental</td></tr>
    <tr><td><img src="docs/assets/chatgpt.png" width="18" height="18" align="absmiddle" alt="ChatGPT">&nbsp;ChatGPT</td><td>Responses</td><td>OAuth (PKCE)</td><td>Plano ChatGPT</td></tr>
    <tr><td><img src="docs/assets/openai.png" width="18" height="18" align="absmiddle" alt="OpenAI">&nbsp;OpenAI</td><td>Chat · Responses</td><td>Chave de API</td><td>Chave de API Platform</td></tr>
    <tr><td><img src="docs/assets/anthropic.png" width="18" height="18" align="absmiddle" alt="Anthropic">&nbsp;Anthropic</td><td>Messages</td><td>Chave de API</td><td>API Messages oficial</td></tr>
    <tr><td><img src="docs/assets/qwen-token-plan.png" width="18" height="18" align="absmiddle" alt="Qwen Token Plan">&nbsp;Qwen&nbsp;Token&nbsp;Plan</td><td>Chat · Responses · Messages</td><td>Chave de API</td><td>Consola Token Plan</td></tr>
    <tr><td><img src="docs/assets/opencode-go.png" width="18" height="18" align="absmiddle" alt="OpenCode Go">&nbsp;OpenCode&nbsp;Go</td><td>Chat · Responses · Messages</td><td>Chave de API</td><td>Assinatura, sem API de quota</td></tr>
    <tr><td><img src="docs/assets/command-code.png" width="18" height="18" align="absmiddle" alt="Command Code">&nbsp;Command&nbsp;Code</td><td>Chat · Responses · Messages</td><td>Chave de API</td><td>API Provider (GOAT ou superior)</td></tr>
    <tr><td><img src="docs/assets/openrouter.png" width="18" height="18" align="absmiddle" alt="OpenRouter">&nbsp;OpenRouter</td><td>Chat · Responses · Messages</td><td>Chave de API</td><td>Agregador</td></tr>
    <tr><td><img src="docs/assets/radius.png" width="18" height="18" align="absmiddle" alt="Radius">&nbsp;Radius</td><td>Nativo do Pi</td><td>Chave de API</td><td>Gateway nativo do Pi (pi-messages)</td></tr>
    <tr><td><img src="docs/assets/kimi-code.png" width="18" height="18" align="absmiddle" alt="Kimi Code">&nbsp;Kimi&nbsp;Code</td><td>Chat · Responses · Messages</td><td>Chave de API</td><td>Assinatura, API de cota</td></tr>
    <tr><td><img src="docs/assets/minimax.png" width="18" height="18" align="absmiddle" alt="MiniMax">&nbsp;MiniMax</td><td>Chat · Messages</td><td>Chave de API</td><td>Assinatura, API de cota</td></tr>
    <tr><td><img src="docs/assets/stepfun.png" width="18" height="18" align="absmiddle" alt="StepFun">&nbsp;StepFun</td><td>Chat · Messages</td><td>Chave de API</td><td>Assinatura, modelos estáticos</td></tr>
    <tr><td><img src="docs/assets/mimo.png" width="18" height="18" align="absmiddle" alt="Xiaomi MiMo">&nbsp;Xiaomi&nbsp;MiMo</td><td>Chat · Responses · Messages</td><td>Chave de API</td><td>Assinatura, API de cota</td></tr>
    <tr><td><img src="docs/assets/zhipu.png" width="18" height="18" align="absmiddle" alt="Zhipu GLM">&nbsp;Zhipu&nbsp;GLM</td><td>Chat · Responses · Messages</td><td>Chave de API</td><td>Assinatura, API de cota</td></tr>
  </tbody>
</table>

Um provider fora do catálogo é adicionado com `provider add --base-url URL --protocols chat,responses`
e guardado como `vendor = "custom"`.

## Início rápido

### Instalação

Pacote de release (sem cadeia Rust no servidor):

```bash
tar -xzf umsp-<version>-x86_64-unknown-linux-musl.tar.gz
sha256sum -c umsp-<version>-x86_64-unknown-linux-musl.tar.gz.sha256
install -Dm755 umsp-<version>-x86_64-unknown-linux-musl/umsp ~/.local/bin/umsp
file ~/.local/bin/umsp                   # ligado estaticamente (static-pie)
```

As tags publicam ficheiros assinados; verifique-os com [`umsp.pub`](umsp.pub) (minisign). Instalar
é consigo — o repositório não tem acesso ao anfitrião. Ver
[Instalar um release](docs/operations.md#installing-a-release).

### Compilar a partir do código

```bash
sudo apt-get install -y musl-tools
rustup target add x86_64-unknown-linux-musl
git clone https://github.com/yilong-musk/umsp.git && cd umsp
./scripts/build-musl.sh                  # saída em dist/
```

### Executar

```bash
umsp init                                # config.toml, env (0600), diretório de estado
$EDITOR ~/.config/umsp/env               # chaves de origem, p. ex. DEEPSEEK_API_KEY=...
umsp client add --name default           # a chave de cliente imprime-se uma vez (umsp_...)
umsp check --json                        # tem de ficar verde
umsp serve                               # imprime {"event":"ready",...}
```

`umsp init` escreve uma configuração funcional com OpenDesign e DeepSeek; adicione mais fornecedores com
`umsp provider add --vendor <id>`.

### Primeiro pedido

```bash
export UMSP_API_KEY=umsp_xxx
curl -s http://127.0.0.1:3460/v1/models -H "x-api-key: $UMSP_API_KEY" | jq

curl -s http://127.0.0.1:3460/v1/chat/completions \
  -H "x-api-key: $UMSP_API_KEY" -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"Reply with only: OK"}]}' | jq
```

`Authorization: Bearer ***` é equivalente a `x-api-key`.

### Chaves de cliente e limites

Cada chave pode ter limites opcionais; não os definir significa sem limite. Definem-se em
`umsp client add` e mudam-se com `umsp client update <name>`:

- `--expires-in 30d` — a chave é recusada depois disso (`--no-expiry` remove-o).
- `--max-concurrency 1` — no máximo N (1-9) chamadas de modelo em curso (`--no-concurrency-limit`).
- `--budget-tokens 5000000` — orçamento de tokens para a vida (`--reset-usage` / `--no-budget`).

As chaves não estão ligadas a um dispositivo nem a um IP. Ainda assim recomenda-se uma chave por dispositivo: dá
revogação por dispositivo e números mais limpos em `umsp usage by-client`.
Pormenores: [docs/configuration.md](docs/configuration.md#client-limits).

## Configuração

`umsp init` escreve `~/.config/umsp/config.toml`. Providers, modelos e clientes gerem-se
a partir da CLI; a edição manual só é necessária para campos avançados.

- As chaves de origem vivem em `~/.config/umsp/env`, nunca em `config.toml`; `api_key_env` contém
  apenas o nome da variável.
- Precedência: `--config` > `$UMSP_CONFIG` > `~/.config/umsp/config.toml`;
  `$UMSP_LISTEN`, `$UMSP_STATE_DIR`, `$UMSP_ENV_FILE` substituem caminhos individuais.
- Quem chama vê apenas ids de modelos lógicos. A porta lê a lista de modelos de cada fornecedor de
  12 em 12 horas, e `umsp catalog refresh` lê de imediato. `allowed_models = ["*"]` (ou uma
  lista vazia) expõe o catálogo completo a um cliente.

`~/.config/umsp/config.toml` mínimo:

```toml
[server]
listen = "127.0.0.1:3460"
state_dir = "~/.local/share/umsp"

[[providers]]
id = "deepseek"
vendor = "deepseek"                       # catálogo integrado; endpoints e quirks vêm daqui
base_url = "https://api.deepseek.com"
anthropic_base_url = "https://api.deepseek.com/anthropic"
api_key_env = "DEEPSEEK_API_KEY"          # só o nome; o valor vive em env
protocols = ["chat", "responses", "messages"]
quirks = "deepseek"

[[models]]
id = "deepseek-v4.1-flash"                # quem chama só conhece este id lógico
aliases = ["deepseek-flash"]
context_length = 1048000
max_completion_tokens = 128000
capabilities = ["text", "vision", "tools", "reasoning"]
backends = [{ provider = "deepseek", upstream = "deepseek-flash" }]

[[clients]]
name = "hermes"
key_hash = "sha256:..."                   # escrito por `umsp client add`
key_prefix = "umsp_ab12cd34"
allowed_models = ["*"]
```

Esquema completo e referência da CLI: [docs/configuration.md](docs/configuration.md).

## Comandos habituais

```bash
umsp provider list|add|remove|test      # instâncias de origem; add usa o catálogo integrado de fornecedores
umsp login|logout <provider>            # sessões OAuth (Grok, ChatGPT)
umsp model list|add|remove              # modelos lógicos e aliases
umsp model backend add|remove           # ligar ou desligar um backend
umsp client list|add|remove|rotate      # chaves e limites de cliente
umsp env list|set|unset                 # chaves de origem, mascaradas
umsp usage summary|by-model|by-client|by-provider|prune
umsp usage history                     # totais de vida a partir do arquivo horário
umsp doctor [--online]                  # diagnóstico; --online gasta alguns tokens
```

Todos os subcomandos suportam `--json`.

## Endpoints HTTP

| Método | Caminho | Auth | Função |
|---|---|---|---|
| GET | `/healthz` | Não | Estado, circuito, uso fresco |
| GET | `/metrics` | Não | Texto Prometheus, só em loopback |
| GET | `/v1/models` | Sim | Registo de modelos lógicos |
| POST | `/v1/chat/completions` | Sim | Chat Completions, em fluxo e fora de fluxo |
| POST | `/v1/responses` | Sim | Responses, em fluxo e fora de fluxo |
| POST | `/v1/messages` | Sim | Anthropic Messages, em fluxo e fora de fluxo |
| POST | `/v1/messages/count_tokens` | Sim | Faz de proxy onde o backend o suporta |
| HEAD | `/api/hello` | Não | Aquecimento da ligação do Claude Code |

## Subscrições

Grok e ChatGPT usam sessões OAuth em vez de chaves de API; cada id de provider recebe o seu próprio
ficheiro de sessão.

```bash
umsp provider add --vendor grok && umsp login grok
umsp provider add --vendor chatgpt && umsp login chatgpt
```

Confira o resultado do login do ChatGPT no terminal. Para sessões antigas, use `umsp login chatgpt --bind-legacy` apenas quando solicitado e com a conta original.

O Grok é uma integração de subscrição via proxy de CLI, não uma API oficial: pode partir sem
aviso e pode violar os termos de serviço da xAI, incluindo a suspensão da conta. Use-o apenas
com uma conta que esteja disposto a arriscar. O ChatGPT usa Sign in with ChatGPT (PKCE em
`127.0.0.1`). Pormenores: [docs/model-routing.md](docs/model-routing.md).

## Documentação

| Documento | Conteúdo |
|---|---|
| [docs/configuration.md](docs/configuration.md) | Esquema de configuração, referência da CLI, fluxos de provider/model/cliente |
| [docs/operations.md](docs/operations.md) | Endpoints, métricas, registo de pedidos, códigos de saída, systemd, resolução de problemas |
| [docs/protocols.md](docs/protocols.md) | Quirks por origem, comutação, transparência, SSE, Responses, Messages |
| [docs/model-routing.md](docs/model-routing.md) | Modelos lógicos, backends, classes de capacidade, fixação, quota do Grok |
| [docs/protocol-matrix.md](docs/protocol-matrix.md) | Matriz de tradução entre protocolos e campos com perda |
| [docs/quirks.md](docs/quirks.md) | Catálogo de quirks de origem |
| [CONTRIBUTING.md](CONTRIBUTING.md) / [SECURITY.md](SECURITY.md) | Regras de desenvolvimento / comunicação de vulnerabilidades |

## Desenvolvimento

```bash
make check          # fmt + clippy -D warnings + testes + verificação só de inglês
./scripts/build-musl.sh
```

O repositório é só em inglês (`AGENTS.md`); as cópias localizadas desta página vivem em
`README.<tag>.md`.

## License

[MIT](LICENSE) © 2026 YiLongMusk
