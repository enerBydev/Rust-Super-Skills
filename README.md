# Rust-Super-Skills

[![CI](https://github.com/enerBydev/Rust-Super-Skills/actions/workflows/ci.yml/badge.svg)](https://github.com/enerBydev/Rust-Super-Skills/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![MSRV: 1.88](https://img.shields.io/badge/MSRV-1.88-orange.svg)](Cargo.toml)

Base de conocimiento Rust fullstack, viva y portable, empaquetada como
**Agent Skills** para cualquier CLI agéntico (OpenCode, Claude Code, Codex,
Gemini CLI, Cursor, Copilot, Zed, Windsurf, Continue, Aider y Amp).

## Arquitectura

```
sources/sources.toml ──► ruststack fetch ──► references/ ──► ruststack index ──► INDEX.md + llms.txt
                                                          │
skills/ + adapters/ ──► ruststack install ──► AGENTS.md · .opencode · .claude · .cursor · copilot · zed · windsurf · continue · aider · amp
                                                          │
                                ruststack verify · lint · scan · eval · metrics ──► CI
```

<!-- Demo GIF: pending a maintainer-provided terminal recording; do not fabricate one. -->

## Qué incluye

- **Router + 14 skills de dominio**: `rust-core`, `rust-async`, `rust-web`,
  `dioxus`, `rust-data`, `rust-tooling`, `rust-macros`, `rust-performance`,
  `rust-ffi`, `rust-security`, `rust-games`, `rust-embedded`, `rust-ml`,
  `rust-blockchain`.
- **Conocimiento generado** desde fuentes canónicas con procedencia, hash y
  fecha (`references/`).
- **CLI `ruststack`**: valida, descarga, indexa, instala, audita y mide.
- **Pipeline auto-actualizable**: workflow semanal que abre un PR con el diff.

## Quickstart

```bash
# Requisitos: Rust stable, git
cargo build --workspace

# Validar contrato de fuentes y skills
cargo run -p ruststack -- validate

# Descargar conocimiento (subconjunto o todo)
cargo run -p ruststack -- fetch
cargo run -p ruststack -- index

# Instalar skills en un agente destino
cargo run -p ruststack -- install --target opencode
cargo run -p ruststack -- install --target all --dest /tmp/agents

# Estado, salud y evaluación
cargo run -p ruststack -- status
cargo run -p ruststack -- doctor
cargo run -p ruststack -- eval
cargo run -p ruststack -- lint
cargo run -p ruststack -- scan --strict
```

### Instaladores

`install.sh` (Unix) e `install.ps1` (Windows) construyen el binario, verifican
su SHA-256 de forma opcional y ejecutan `ruststack install`:

```bash
./install.sh --target all --dest ./agents          # copia
./install.sh --target all --global                 # configuración global por CLI
./install.sh --target all --dest ./agents --link   # symlinks (solo Unix)
./install.sh --dry-run                            # solo muestra los comandos
```

`ruststack install --global` escribe en la configuración global de cada CLI
(OpenCode, Claude Code, Codex, Gemini y Copilot; Cursor, Zed, Windsurf,
Continue, Aider y Amp se omiten porque no tienen ruta global verificada) y
`install --check` la verifica. La tabla completa, los matices por CLI y la
imagen Docker están en
[`docs/installation.md`](docs/installation.md); la vía de publicación del
binario (bloqueada) está en [`docs/distribution.md`](docs/distribution.md).

## Recuperación y contexto

Pipeline de recuperación determinista y offline sobre `references/`:

```bash
# Búsqueda con ranking BM25, contexto y presupuesto de tokens
cargo run -p ruststack -- search "borrow checker" --context 2 --token-budget 4000
cargo run -p ruststack -- search axum --domain web --max-per-file 3

# Contexto mínimo + plantilla lista para el agente (sin LLM propio)
cargo run -p ruststack -- ask "middleware de auth en axum"

# Servidor MCP por stdio (tools: search, route, status, list_skills, get_skill, route_and_load)
cargo run -p ruststack -- mcp

# Índice de símbolos (rustdoc JSON si existe; si no, headings Markdown)
cargo run -p ruststack -- symbols build
cargo run -p ruststack -- symbols query axum::middleware::from_fn
```

- `search` ordena por BM25, deduplica por archivo (`--max-per-file`), añade
  `--context N` y respeta `--token-budget`; los recortes se marcan como
  `truncated`. Sin tokens útiles en la consulta cae a substring.
- `--semantic` usa embeddings **externos**: `.ruststack/embeddings.json`
  (formato documentado en `tools/ruststack/src/semantic.rs`) más
  `RUSTSTACK_EMBED_CMD` para vectorizar la consulta. Sin ambos cae a BM25 y lo
  indica en `note`: el pack no incluye modelo de embeddings y no finge calidad
  semántica.
- `mcp` habla JSON-RPC 2.0 sobre stdio, sin binario extra en PATH: sirve
  `search`, `route`, `status`, `list_skills`, `get_skill` y `route_and_load`,
  y expone cada `SKILL.md` como recurso `skill://<name>/SKILL.md`.
- `symbols build` indexa JSON de rustdoc si alguna fuente lo descarga; hoy el
  snapshot es Markdown, así que indexa headings como best-effort y lo reporta.

## Estructura

```
SKILL.md                  router portable (siempre cargado)
skills/<dominio>/         skills de dominio (progressive disclosure)
references/               conocimiento generado + INDEX.md
sources/sources.toml      fuentes canónicas y su modo de ingesta
tools/ruststack/          CLI en Rust (fetch, index, install, status...)
adapters/                 plantillas por CLI
evals/golden.toml         evaluación estructural de routing
docs/public               documentación pública (submodule)
docs/internal             documentación interna (submodule)
```

## Documentación

- Pública: [`docs/public`](docs/public) → https://github.com/enerBydev/Rust-Super-Skills-docs.public
- Interna: [`docs/internal`](docs/internal) (privada, acceso del equipo)

## Licencia

MIT OR Apache-2.0. El conocimiento descargado conserva la licencia de su fuente;
consulta `references/INDEX.md` y el lockfile para la procedencia.
