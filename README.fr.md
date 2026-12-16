# UMSP — Universal Model Service Provider

[![CI](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml/badge.svg)](https://github.com/yilong-musk/umsp/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.88+-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[Deutsch](README.de.md) | [English](README.md) | [Español](README.es.md) | Français | [日本語](README.ja.md) | [한국어](README.ko.md) | [Português](README.pt.md) | [Русский](README.ru.md) | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md)

Une passerelle d'IA **à binaire unique, en loopback seulement**. Elle expose OpenAI Chat Completions, OpenAI
Responses et Anthropic Messages sur un seul port, transmet chaque requête à un amont et
traduit entre protocoles quand le backend ne parle pas celui de l'appelant. Pas d'UI,
de base de données, de Redis ni de Docker.

## Fournisseurs intégrés

`umsp vendor list` affiche le catalogue ci-dessous. `provider add --vendor <id>` transforme un fournisseur
en instance de provider indépendante : ajouter deux fois le même fournisseur donne `deepseek` et
`deepseek-2`, chacun avec sa propre clé et sa propre session OAuth.

<table>
  <thead>
    <tr><th width="180">Fournisseur</th><th>Protocoles</th><th>Auth</th><th>Remarques</th></tr>
  </thead>
  <tbody>
    <tr><td><img src="docs/assets/open-design.png" width="18" height="18" align="absmiddle" alt="OpenDesign">&nbsp;OpenDesign</td><td>Chat · Responses · Messages</td><td>Clé API</td><td>Revendeur compatible OpenAI</td></tr>
    <tr><td><img src="docs/assets/deepseek.png" width="18" height="18" align="absmiddle" alt="DeepSeek">&nbsp;DeepSeek</td><td>Chat · Responses · Messages</td><td>Clé API</td><td>API officielle</td></tr>
    <tr><td><img src="docs/assets/grok.png" width="18" height="18" align="absmiddle" alt="Grok">&nbsp;Grok</td><td>Responses</td><td>OAuth (code d'appareil)</td><td>Abonnement, expérimental</td></tr>
    <tr><td><img src="docs/assets/chatgpt.png" width="18" height="18" align="absmiddle" alt="ChatGPT">&nbsp;ChatGPT</td><td>Responses</td><td>OAuth (PKCE)</td><td>Forfait ChatGPT</td></tr>
    <tr><td><img src="docs/assets/openai.png" width="18" height="18" align="absmiddle" alt="OpenAI">&nbsp;OpenAI</td><td>Chat · Responses</td><td>Clé API</td><td>Clé API Platform</td></tr>
    <tr><td><img src="docs/assets/anthropic.png" width="18" height="18" align="absmiddle" alt="Anthropic">&nbsp;Anthropic</td><td>Messages</td><td>Clé API</td><td>API Messages officielle</td></tr>
    <tr><td><img src="docs/assets/qwen-token-plan.png" width="18" height="18" align="absmiddle" alt="Qwen Token Plan">&nbsp;Qwen&nbsp;Token&nbsp;Plan</td><td>Chat · Responses · Messages</td><td>Clé API</td><td>Console Token Plan</td></tr>
    <tr><td><img src="docs/assets/opencode-go.png" width="18" height="18" align="absmiddle" alt="OpenCode Go">&nbsp;OpenCode&nbsp;Go</td><td>Chat · Responses · Messages</td><td>Clé API</td><td>Abonnement, pas d'API de quota</td></tr>
    <tr><td><img src="docs/assets/command-code.png" width="18" height="18" align="absmiddle" alt="Command Code">&nbsp;Command&nbsp;Code</td><td>Chat · Responses · Messages</td><td>Clé API</td><td>API Provider (GOAT et supérieur)</td></tr>
    <tr><td><img src="docs/assets/openrouter.png" width="18" height="18" align="absmiddle" alt="OpenRouter">&nbsp;OpenRouter</td><td>Chat · Responses · Messages</td><td>Clé API</td><td>Agrégateur</td></tr>
    <tr><td><img src="docs/assets/radius.png" width="18" height="18" align="absmiddle" alt="Radius">&nbsp;Radius</td><td>Natif Pi</td><td>Clé API</td><td>Passerelle native Pi (pi-messages)</td></tr>
    <tr><td><img src="docs/assets/kimi-code.png" width="18" height="18" align="absmiddle" alt="Kimi Code">&nbsp;Kimi&nbsp;Code</td><td>Chat · Responses · Messages</td><td>Clé API</td><td>Abonnement, API de quotas</td></tr>
    <tr><td><img src="docs/assets/minimax.png" width="18" height="18" align="absmiddle" alt="MiniMax">&nbsp;MiniMax</td><td>Chat · Messages</td><td>Clé API</td><td>Abonnement, API de quotas</td></tr>
    <tr><td><img src="docs/assets/stepfun.png" width="18" height="18" align="absmiddle" alt="StepFun">&nbsp;StepFun</td><td>Chat · Messages</td><td>Clé API</td><td>Abonnement, modèles statiques</td></tr>
    <tr><td><img src="docs/assets/mimo.png" width="18" height="18" align="absmiddle" alt="Xiaomi MiMo">&nbsp;Xiaomi&nbsp;MiMo</td><td>Chat · Responses · Messages</td><td>Clé API</td><td>Abonnement, API de quotas</td></tr>
    <tr><td><img src="docs/assets/zhipu.png" width="18" height="18" align="absmiddle" alt="Zhipu GLM">&nbsp;Zhipu&nbsp;GLM</td><td>Chat · Responses · Messages</td><td>Clé API</td><td>Abonnement, API de quotas</td></tr>
  </tbody>
</table>

Un provider hors catalogue s'ajoute avec `provider add --base-url URL --protocols chat,responses`
et est enregistré comme `vendor = "custom"`.

## Démarrage rapide

### Installation

Paquet de release (pas de chaîne Rust sur le serveur) :

```bash
tar -xzf umsp-<version>-x86_64-unknown-linux-musl.tar.gz
sha256sum -c umsp-<version>-x86_64-unknown-linux-musl.tar.gz.sha256
install -Dm755 umsp-<version>-x86_64-unknown-linux-musl/umsp ~/.local/bin/umsp
file ~/.local/bin/umsp                   # lié en static-pie
```

Les tags publient des archives signées ; vérifiez-les avec [`umsp.pub`](umsp.pub) (minisign). L'installation
est à votre charge — le dépôt n'a aucun accès à l'hôte. Voir
[Installer une release](docs/operations.md#installing-a-release).

### Compiler depuis les sources

```bash
sudo apt-get install -y musl-tools
rustup target add x86_64-unknown-linux-musl
git clone https://github.com/yilong-musk/umsp.git && cd umsp
./scripts/build-musl.sh                  # sortie dans dist/
```

### Lancer

```bash
umsp init                                # config.toml, env (0600), répertoire d'état
$EDITOR ~/.config/umsp/env               # ajouter les clés amont, p. ex. DEEPSEEK_API_KEY=...
umsp client add --name default           # affiche la clé client une seule fois (umsp_...)
umsp check --json                        # doit être vert
umsp serve                               # affiche {"event":"ready",...}
```

`umsp init` écrit une configuration fonctionnelle avec OpenDesign et DeepSeek ; ajoutez d'autres fournisseurs avec
`umsp provider add --vendor <id>`.

### Première requête

```bash
export UMSP_API_KEY=umsp_xxx
curl -s http://127.0.0.1:3460/v1/models -H "x-api-key: $UMSP_API_KEY" | jq

curl -s http://127.0.0.1:3460/v1/chat/completions \
  -H "x-api-key: $UMSP_API_KEY" -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"Reply with only: OK"}]}' | jq
```

`Authorization: Bearer ***` équivaut à `x-api-key`.

### Clés client et limites

Chaque clé peut porter des limites facultatives ; ne pas les fixer signifie illimité. On les pose avec
`umsp client add` et on les change avec `umsp client update <name>` :

- `--expires-in 30d` — la clé est refusée passé ce délai (`--no-expiry` l'enlève).
- `--max-concurrency 1` — au plus N (1-9) appels de modèle en cours (`--no-concurrency-limit`).
- `--budget-tokens 5000000` — budget de tokens à vie (`--reset-usage` / `--no-budget`).

Les clés ne sont liées ni à un appareil ni à une IP. Une clé par appareil reste recommandée : elle donne
une révocation par appareil et des chiffres `umsp usage by-client` plus propres.
Détails : [docs/configuration.md](docs/configuration.md#client-limits).

## Configuration

`umsp init` écrit `~/.config/umsp/config.toml`. Les providers, modèles et clients se gèrent
depuis la CLI ; l'édition manuelle ne sert qu'aux champs avancés.

- Les clés amont vivent dans `~/.config/umsp/env`, jamais dans `config.toml` ; `api_key_env` ne contient
  que le nom de la variable.
- Préséance : `--config` > `$UMSP_CONFIG` > `~/.config/umsp/config.toml` ;
  `$UMSP_LISTEN`, `$UMSP_STATE_DIR`, `$UMSP_ENV_FILE` remplacent des chemins isolés.
- Les appelants ne voient que des ids de modèles logiques. La passerelle lit la liste de modèles de chaque
  provider toutes les 12 heures, et `umsp catalog refresh` la relit immédiatement. `allowed_models = ["*"]`
  (ou une liste vide) expose le catalogue complet à un client.

`~/.config/umsp/config.toml` minimal :

```toml
[server]
listen = "127.0.0.1:3460"
state_dir = "~/.local/share/umsp"

[[providers]]
id = "deepseek"
vendor = "deepseek"                       # built-in catalog; endpoints and quirks come from it
base_url = "https://api.deepseek.com"
anthropic_base_url = "https://api.deepseek.com/anthropic"
api_key_env = "DEEPSEEK_API_KEY"          # name only; the value lives in env
protocols = ["chat", "responses", "messages"]
quirks = "deepseek"

[[models]]
id = "deepseek-v4.1-flash"                # callers only know this logical id
aliases = ["deepseek-flash"]
context_length = 1048000
max_completion_tokens = 128000
capabilities = ["text", "vision", "tools", "reasoning"]
backends = [{ provider = "deepseek", upstream = "deepseek-flash" }]

[[clients]]
name = "hermes"
key_hash = "sha256:..."                   # written by `umsp client add`
key_prefix = "umsp_ab12cd34"
allowed_models = ["*"]
```

Schéma complet et référence CLI : [docs/configuration.md](docs/configuration.md).

## Commandes courantes

```bash
umsp provider list|add|remove|test      # instances amont ; add utilise le catalogue intégré
umsp login|logout <provider>            # sessions OAuth (Grok, ChatGPT)
umsp model list|add|remove              # modèles logiques et alias
umsp model backend add|remove           # attacher/détacher un backend
umsp client list|add|remove|rotate      # clés client et limites
umsp env list|set|unset                 # clés amont, masquées
umsp usage summary|by-model|by-client|by-provider|prune
umsp usage history                     # totaux sur toute la durée depuis l'archive horaire
umsp doctor [--online]                  # diagnostic ; --online dépense quelques tokens
```

Chaque sous-commande accepte `--json`.

## Endpoints HTTP

| Méthode | Chemin | Auth | Rôle |
|---|---|---|---|
| GET | `/healthz` | Non | État, état du circuit, usage frais |
| GET | `/metrics` | Non | Texte Prometheus, loopback seulement |
| GET | `/v1/models` | Oui | Registre des modèles logiques |
| POST | `/v1/chat/completions` | Oui | Chat Completions, en flux et hors flux |
| POST | `/v1/responses` | Oui | Responses, en flux et hors flux |
| POST | `/v1/messages` | Oui | Anthropic Messages, en flux et hors flux |
| POST | `/v1/messages/count_tokens` | Oui | Relais là où le backend le prend en charge |
| HEAD | `/api/hello` | Non | Préchauffage de connexion Claude Code |

## Abonnements

Grok et ChatGPT utilisent des sessions OAuth au lieu de clés d'API ; chaque id de provider reçoit son propre
fichier de session.

```bash
umsp provider add --vendor grok && umsp login grok
umsp provider add --vendor chatgpt && umsp login chatgpt
```

Vérifiez le résultat de la connexion à ChatGPT dans le terminal. Pour les anciennes sessions, utilisez `umsp login chatgpt --bind-legacy` uniquement sur demande et avec le compte d’origine.

Grok est une intégration d'abonnement via proxy CLI, pas une API officielle : elle peut casser sans
préavis et peut enfreindre les conditions d'utilisation d'xAI, y compris la suspension du compte. Ne
l'utilisez qu'avec un compte que vous acceptez de risquer. ChatGPT utilise Sign in with ChatGPT (PKCE sur
`127.0.0.1`). Détails : [docs/model-routing.md](docs/model-routing.md).

## Documentation

| Document | Contenu |
|---|---|
| [docs/configuration.md](docs/configuration.md) | Schéma de configuration, référence CLI, flux provider/model/client |
| [docs/operations.md](docs/operations.md) | Endpoints, métriques, registre, codes de sortie, systemd, dépannage |
| [docs/protocols.md](docs/protocols.md) | Quirks par amont, bascule, transparence, SSE, Responses, Messages |
| [docs/model-routing.md](docs/model-routing.md) | Modèles logiques, backends, classes de capacité, épinglage, quota Grok |
| [docs/protocol-matrix.md](docs/protocol-matrix.md) | Matrice de traduction entre protocoles et champs avec perte |
| [docs/quirks.md](docs/quirks.md) | Catalogue des quirks amont |
| [CONTRIBUTING.md](CONTRIBUTING.md) / [SECURITY.md](SECURITY.md) | Règles de développement / signalement de vulnérabilités |

## Développement

```bash
make check          # fmt + clippy -D warnings + tests + contrôle anglais seul
./scripts/build-musl.sh
```

Le dépôt est en anglais seulement (`AGENTS.md`) ; les copies localisées de cette page vivent dans
`README.<tag>.md`.

## License

[MIT](LICENSE) © 2026 YiLongMusk
