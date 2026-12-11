# Rust-Super-Skills

[![CI](https://github.com/enerBydev/Rust-Super-Skills/actions/workflows/ci.yml/badge.svg)](https://github.com/enerBydev/Rust-Super-Skills/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![MSRV: 1.88](https://img.shields.io/badge/MSRV-1.88-orange.svg)](Cargo.toml)

Base de conocimiento Rust fullstack, viva y portable, empaquetada como
**Agent Skills** para cualquier CLI agéntico (OpenCode, Claude Code, Codex,
Gemini CLI, Cursor, Copilot).

## Arquitectura

```
sources/sources.toml ──► ruststack fetch ──► references/ ──► ruststack index ──► INDEX.md + llms.txt
                                                          │
skills/ + adapters/ ──► ruststack install ──► AGENTS.md · .opencode · .claude · .cursor · copilot
                                                          │
                                ruststack verify · lint · scan · eval · metrics ──► CI
```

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
