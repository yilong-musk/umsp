# UMSP — Universal Model Service Provider

[![CI](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml/badge.svg)](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.88+-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[Deutsch](README.de.md) | [English](README.md) | Español | [Français](README.fr.md) | [日本語](README.ja.md) | [한국어](README.ko.md) | [Português](README.pt.md) | [Русский](README.ru.md) | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md)

Una pasarela de IA de **un solo binario, solo en loopback**. Expone OpenAI Chat Completions, OpenAI
Responses y Anthropic Messages en un solo puerto, reenvía cada petición a un origen y traduce entre
protocolos cuando el backend no habla el de quien llama. Sin UI, base de datos, Redis ni Docker.

## Proveedores integrados

`umsp vendor list` imprime el catálogo de abajo. `provider add --vendor <id>` convierte un proveedor
en una instancia de provider independiente: añadir el mismo proveedor dos veces da `deepseek` y
`deepseek-2`, cada uno con su propia clave y su propia sesión OAuth.

<table>
  <thead>
    <tr><th width="180">Proveedor</th><th>Protocolos</th><th>Auth</th><th>Notas</th></tr>
  </thead>
  <tbody>
    <tr><td><img src="docs/assets/open-design.png" width="18" height="18" align="absmiddle" alt="OpenDesign">&nbsp;OpenDesign</td><td>Chat · Responses · Messages</td><td>Clave de API</td><td>Revendedor compatible con OpenAI</td></tr>
    <tr><td><img src="docs/assets/deepseek.png" width="18" height="18" align="absmiddle" alt="DeepSeek">&nbsp;DeepSeek</td><td>Chat · Responses · Messages</td><td>Clave de API</td><td>API oficial</td></tr>
    <tr><td><img src="docs/assets/grok.png" width="18" height="18" align="absmiddle" alt="Grok">&nbsp;Grok</td><td>Responses</td><td>OAuth (código de dispositivo)</td><td>Suscripción, experimental</td></tr>
    <tr><td><img src="docs/assets/chatgpt.png" width="18" height="18" align="absmiddle" alt="ChatGPT">&nbsp;ChatGPT</td><td>Responses</td><td>OAuth (PKCE)</td><td>Plan de ChatGPT</td></tr>
    <tr><td><img src="docs/assets/openai.png" width="18" height="18" align="absmiddle" alt="OpenAI">&nbsp;OpenAI</td><td>Chat · Responses</td><td>Clave de API</td><td>Clave de API de Platform</td></tr>
    <tr><td><img src="docs/assets/anthropic.png" width="18" height="18" align="absmiddle" alt="Anthropic">&nbsp;Anthropic</td><td>Messages</td><td>Clave de API</td><td>API Messages oficial</td></tr>
    <tr><td><img src="docs/assets/qwen-token-plan.png" width="18" height="18" align="absmiddle" alt="Qwen Token Plan">&nbsp;Qwen&nbsp;Token&nbsp;Plan</td><td>Chat · Responses · Messages</td><td>Clave de API</td><td>Consola de Token Plan</td></tr>
    <tr><td><img src="docs/assets/opencode-go.png" width="18" height="18" align="absmiddle" alt="OpenCode Go">&nbsp;OpenCode&nbsp;Go</td><td>Chat · Responses · Messages</td><td>Clave de API</td><td>Suscripción, sin API de cuota</td></tr>
    <tr><td><img src="docs/assets/command-code.png" width="18" height="18" align="absmiddle" alt="Command Code">&nbsp;Command&nbsp;Code</td><td>Chat · Responses · Messages</td><td>Clave de API</td><td>API de proveedor (GOAT o superior)</td></tr>
    <tr><td><img src="docs/assets/openrouter.png" width="18" height="18" align="absmiddle" alt="OpenRouter">&nbsp;OpenRouter</td><td>Chat · Responses · Messages</td><td>Clave de API</td><td>Agregador</td></tr>
    <tr><td><img src="docs/assets/radius.png" width="18" height="18" align="absmiddle" alt="Radius">&nbsp;Radius</td><td>Nativo de Pi</td><td>Clave de API</td><td>Gateway nativo de Pi (pi-messages)</td></tr>
    <tr><td><img src="docs/assets/kimi-code.png" width="18" height="18" align="absmiddle" alt="Kimi Code">&nbsp;Kimi&nbsp;Code</td><td>Chat · Responses · Messages</td><td>Clave de API</td><td>Suscripción, API de cuota</td></tr>
    <tr><td><img src="docs/assets/minimax.png" width="18" height="18" align="absmiddle" alt="MiniMax">&nbsp;MiniMax</td><td>Chat · Messages</td><td>Clave de API</td><td>Suscripción, API de cuota</td></tr>
    <tr><td><img src="docs/assets/stepfun.png" width="18" height="18" align="absmiddle" alt="StepFun">&nbsp;StepFun</td><td>Chat · Messages</td><td>Clave de API</td><td>Suscripción, modelos estáticos</td></tr>
    <tr><td><img src="docs/assets/mimo.png" width="18" height="18" align="absmiddle" alt="Xiaomi MiMo">&nbsp;Xiaomi&nbsp;MiMo</td><td>Chat · Responses · Messages</td><td>Clave de API</td><td>Suscripción, API de cuota</td></tr>
    <tr><td><img src="docs/assets/zhipu.png" width="18" height="18" align="absmiddle" alt="Zhipu GLM">&nbsp;Zhipu&nbsp;GLM</td><td>Chat · Responses · Messages</td><td>Clave de API</td><td>Suscripción, API de cuota</td></tr>
  </tbody>
</table>

Un proveedor fuera del catálogo se añade con `provider add --base-url URL --protocols chat,responses`
y se guarda como `vendor = "custom"`.

## Inicio rápido

### Instalación

Paquete de release (sin cadena Rust en el servidor):

```bash
tar -xzf umsp-<version>-x86_64-unknown-linux-musl.tar.gz
sha256sum -c umsp-<version>-x86_64-unknown-linux-musl.tar.gz.sha256
install -Dm755 umsp-<version>-x86_64-unknown-linux-musl/umsp ~/.local/bin/umsp
file ~/.local/bin/umsp                   # enlazado static-pie
```

Los tags publican archivos firmados; compruébelos con [`umsp.pub`](umsp.pub) (minisign). Instalarlo
es cosa suya: el repositorio no tiene acceso al host. Véase
[Instalar un release](docs/operations.md#installing-a-release).

### Compilar desde el código

```bash
sudo apt-get install -y musl-tools
rustup target add x86_64-unknown-linux-musl
git clone https://github.com/yilong-musk/umsp.git && cd umsp
./scripts/build-musl.sh                  # la salida queda en dist/
```

### Ejecutar

```bash
umsp init                                # config.toml, env (0600), directorio de estado
$EDITOR ~/.config/umsp/env               # claves de origen, p. ej. DEEPSEEK_API_KEY=...
umsp client add --name default           # la clave de cliente se imprime una vez (umsp_...)
umsp check --json                        # tiene que salir en verde
umsp serve                               # imprime {"event":"ready",...}
```

`umsp init` escribe una configuración funcional con OpenDesign y DeepSeek; añada más proveedores con
`umsp provider add --vendor <id>`.

### Primera petición

```bash
export UMSP_API_KEY=umsp_xxx
curl -s http://127.0.0.1:3460/v1/models -H "x-api-key: $UMSP_API_KEY" | jq

curl -s http://127.0.0.1:3460/v1/chat/completions \
  -H "x-api-key: $UMSP_API_KEY" -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"Reply with only: OK"}]}' | jq
```

`Authorization: Bearer ***` equivale a `x-api-key`.

### Claves de cliente y límites

Cada clave puede llevar límites opcionales; no ponerlos significa sin límite. Se fijan en
`umsp client add` y se cambian con `umsp client update <name>`:

- `--expires-in 30d` — rechaza la clave pasado ese plazo (`--no-expiry` lo quita).
- `--max-concurrency 1` — como mucho N (1-9) llamadas a modelo en vuelo (`--no-concurrency-limit`).
- `--budget-tokens 5000000` — presupuesto de tokens de por vida (`--reset-usage` / `--no-budget`).

Las claves no están vinculadas a un dispositivo ni a una IP. Aun así se recomienda una clave por
dispositivo: permite la revocación por dispositivo y unas cifras más limpias en
`umsp usage by-client`. Detalles: [docs/configuration.md](docs/configuration.md#client-limits).

## Configuración

`umsp init` escribe `~/.config/umsp/config.toml`. Los proveedores, los modelos y los clientes se
gestionan desde la CLI; editar a mano solo hace falta para campos avanzados.

- Las claves de origen viven en `~/.config/umsp/env`, nunca en `config.toml`; `api_key_env` solo
  contiene el nombre de la variable.
- Precedencia: `--config` > `$UMSP_CONFIG` > `~/.config/umsp/config.toml`;
  `$UMSP_LISTEN`, `$UMSP_STATE_DIR` y `$UMSP_ENV_FILE` sustituyen rutas sueltas.
- Quien llama solo ve ids de modelo lógicos. La pasarela lee la lista de modelos de cada proveedor
  cada 12 horas, y `umsp catalog refresh` lee de inmediato. `allowed_models = ["*"]` (o una lista
  vacía) expone el catálogo completo a un cliente.

`~/.config/umsp/config.toml` mínimo:

```toml
[server]
listen = "127.0.0.1:3460"
state_dir = "~/.local/share/umsp"

[[providers]]
id = "deepseek"
vendor = "deepseek"                       # catálogo integrado; de ahí salen endpoints y quirks
base_url = "https://api.deepseek.com"
anthropic_base_url = "https://api.deepseek.com/anthropic"
api_key_env = "DEEPSEEK_API_KEY"          # solo el nombre; el valor vive en env
protocols = ["chat", "responses", "messages"]
quirks = "deepseek"

[[models]]
id = "deepseek-v4.1-flash"                # quien llama solo conoce este id lógico
aliases = ["deepseek-flash"]
context_length = 1048000
max_completion_tokens = 128000
capabilities = ["text", "vision", "tools", "reasoning"]
backends = [{ provider = "deepseek", upstream = "deepseek-flash" }]

[[clients]]
name = "hermes"
key_hash = "sha256:..."                   # lo escribe `umsp client add`
key_prefix = "umsp_ab12cd34"
allowed_models = ["*"]
```

Esquema completo y referencia de CLI: [docs/configuration.md](docs/configuration.md).

## Comandos habituales

```bash
umsp provider list|add|remove|test      # instancias de origen; add usa el catálogo integrado de proveedores
umsp login|logout <provider>            # sesiones OAuth (Grok, ChatGPT)
umsp model list|add|remove              # modelos lógicos y alias
umsp model backend add|remove           # enganchar o soltar un backend
umsp client list|add|remove|rotate      # claves de cliente y límites
umsp env list|set|unset                 # claves de origen, enmascaradas
umsp usage summary|by-model|by-client|by-provider|prune
umsp usage history                     # totales de vida desde el archivo por horas
umsp doctor [--online]                  # diagnóstico; --online gasta unos pocos tokens
```

Todos los subcomandos admiten `--json`.

## Endpoints HTTP

| Método | Ruta | Auth | Propósito |
|---|---|---|---|
| GET | `/healthz` | No | Estado, estado del cortacircuitos, uso fresco |
| GET | `/metrics` | No | Texto Prometheus, solo loopback |
| GET | `/v1/models` | Sí | Registro de modelos lógicos |
| POST | `/v1/chat/completions` | Sí | Chat Completions, con y sin streaming |
| POST | `/v1/responses` | Sí | Responses, con y sin streaming |
| POST | `/v1/messages` | Sí | Anthropic Messages, con y sin streaming |
| POST | `/v1/messages/count_tokens` | Sí | Se hace de proxy donde el backend lo admite |
| HEAD | `/api/hello` | No | Calentamiento de la conexión de Claude Code |

## Suscripciones

Grok y ChatGPT usan sesiones OAuth en lugar de claves de API; cada id de proveedor tiene su propio
archivo de sesión.

```bash
umsp provider add --vendor grok && umsp login grok
umsp provider add --vendor chatgpt && umsp login chatgpt
```

Comprueba el resultado del inicio de sesión de ChatGPT en la terminal. En sesiones antiguas, usa `umsp login chatgpt --bind-legacy` solo si se te solicita y con la cuenta original.

Grok es una integración de suscripción mediante un proxy de CLI, no una API oficial: puede romperse
sin aviso y puede infringir las condiciones del servicio de xAI, incluida la suspensión de la cuenta.
Úselo solo con una cuenta que esté dispuesto a arriesgar. ChatGPT usa Sign in with ChatGPT (PKCE en
`127.0.0.1`). Detalles: [docs/model-routing.md](docs/model-routing.md).

## Documentación

| Documento | Contenido |
|---|---|
| [docs/configuration.md](docs/configuration.md) | Esquema de configuración, referencia de CLI, flujos de provider/model/client |
| [docs/operations.md](docs/operations.md) | Endpoints, métricas, registro de peticiones, códigos de salida, systemd, resolución de problemas |
| [docs/protocols.md](docs/protocols.md) | Peculiaridades por origen, conmutación, transparencia, SSE, Responses, Messages |
| [docs/model-routing.md](docs/model-routing.md) | Modelos lógicos, backends, clases de capacidad, fijación, cuota de Grok |
| [docs/protocol-matrix.md](docs/protocol-matrix.md) | Matriz de traducción entre protocolos y campos con pérdida |
| [docs/quirks.md](docs/quirks.md) | Catálogo de peculiaridades de origen |
| [CONTRIBUTING.md](CONTRIBUTING.md) / [SECURITY.md](SECURITY.md) | Reglas de desarrollo / aviso de vulnerabilidades |

## Desarrollo

```bash
make check          # fmt + clippy -D warnings + pruebas + comprobación de solo inglés
./scripts/build-musl.sh
```

El repositorio es solo en inglés (`AGENTS.md`); las copias localizadas de esta página viven en
`README.<tag>.md`.

## License

[MIT](LICENSE) © 2026 YiLongMusk
