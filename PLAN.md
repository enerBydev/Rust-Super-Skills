# Rust-Super-Skills — Plan de ejecución

> Estado: **activo**. Este documento es la fuente de verdad del plan. Cada fase
> declara entregables, criterios de aceptación y el comando que la verifica.

## 1. Visión

Construir una base de conocimiento **viva y portable** sobre el ecosistema
Rust fullstack (lenguaje, async, web, Dioxus, datos y tooling) empaquetada como
*Agent Skills* que funcione en cualquier CLI agéntico: OpenCode, Claude Code,
Codex, Gemini CLI, Cursor y GitHub Copilot.

El proyecto combina:

1. **Contenido curado** (`skills/`, `SKILL.md`): instrucciones concisas con
   *progressive disclosure*.
2. **Conocimiento generado** (`references/`): documentación oficial
   normalizada, con procedencia, hash y fecha.
3. **Un pipeline auto-actualizable** (`ruststack fetch|index`): ingesta desde
   fuentes canónicas, diff revisable y PR automático semanal.
4. **Observabilidad medible**: cada ejecución deja trazas y métricas.

## 2. Principios de diseño

- **Una fuente de verdad, N adaptadores.** El contenido es Markdown + YAML
  frontmatter; cada CLI recibe un adaptador fino.
- **Procedencia sobre volumen.** Se guarda de dónde vino cada documento.
- **El humano decide qué entra.** La automatización propone PRs; nunca
  auto-mergea conocimiento descargado (riesgo de prompt injection).
- **Presupuesto de contexto.** Router pequeño (siempre cargado), skills de
  dominio medianas (bajo demanda), referencias completas (solo con búsqueda).
- **Dogfooding.** La herramienta se escribe en Rust y usa el propio stack.

## 3. Arquitectura

```
sources/sources.toml ──► ruststack fetch ──► references/ (Markdown + procedencia)
                                              │
                              ruststack index ┴─► references/INDEX.md + llms.txt
                                              │
                              ruststack install ─► adapters por CLI
```

Repositorio documental híbrido:

```
docs/public   ── submodule ─► enerBydev/Rust-Super-Skills-docs.public   (público)
docs/internal ── submodule ─► enerBydev/Rust-Super-Skills-docs.internal (privado)
```

## 4. Fases

### F0 — Fundaciones

- **Objetivo:** repositorio, licencias, toolchain y estructura base.
- **Entregables:** repo público `enerBydev/Rust-Super-Skills`, submodules
  `docs/{public,internal}`, `Cargo.toml` workspace, `rust-toolchain.toml`,
  licencias MIT/Apache-2.0, `.gitignore`, `.editorconfig`.
- **Aceptación:** `cargo metadata` resuelve el workspace; los submodules
  existen y apuntan a sus repos.
- **Verificación:** `git submodule status`, `cargo metadata --no-deps`.

### F1 — Contrato de conocimiento

- **Objetivo:** definir el esquema de fuentes y de skills.
- **Entregables:** `sources/sources.toml`, esquema de frontmatter documentado,
  `SKILL.md` router.
- **Aceptación:** `ruststack validate` acepta el contrato y detecta errores
  deliberados en fixtures de test.
- **Verificación:** `cargo run -p ruststack -- validate`.

### F2 — CLI `ruststack` + observabilidad

- **Objetivo:** herramienta completa para el ciclo de vida del conocimiento.
- **Entregables:** comandos `validate`, `fetch`, `index`, `install`, `status`,
  `doctor`, `feedback`, `eval`, `lint`, `version-drift`, `search`, `route`,
  `scan`; trazas `tracing`, métricas JSONL, reportes `--json`.
- **Aceptación:** tests unitarios e integración verdes; `clippy -D warnings`;
  cada comando deja una línea de métricas.
- **Verificación:** `cargo test --workspace`, `scripts/quality-gate.sh`.

### F3 — Contenido de skills

- **Objetivo:** router + 6 skills de dominio con contenido real.
- **Entregables:** `rust-core`, `rust-async`, `rust-web`, `dioxus`,
  `rust-data`, `rust-tooling`; adaptadores `AGENTS.md`, `CLAUDE.md`,
  `GEMINI.md`, Cursor, Copilot.
- **Aceptación:** frontmatter válido, triggers no vacíos, referencias cruzadas
  existentes, `install --target all` produce el árbol esperado.
- **Verificación:** `ruststack validate && ruststack eval`.

### F4 — Documentación híbrida

- **Objetivo:** documentación pública e interna completa en sus submodules.
- **Entregables:** `docs/public` (arquitectura, guías, referencia, roadmap) y
  `docs/internal` (devlog, decisiones, observabilidad, seguridad, release).
- **Aceptación:** ambos repos con estructura navegable, commits propios y
  punteros actualizados en el repo principal.
- **Verificación:** `git -C docs/public log --oneline`, `git submodule status`.

### F5 — Calidad, medición y CI

- **Objetivo:** pipeline verificable en cada push.
- **Entregables:** `evals/golden.toml`, `scripts/quality-gate.sh`,
  `.github/workflows/ci.yml` (fmt, clippy, tests, validate, index, eval, lint,
  scan, doc, doctor), `.github/workflows/sync.yml` (fetch + index + `SYNC_LOG.md`
  + version-drift issue + PR), `SYNC_LOG.md`.
- **Aceptación:** CI ejecuta fmt + clippy + test + validate + index --check +
  eval + doctor; el workflow semanal abre PR con el diff de conocimiento.
- **Verificación:** `scripts/quality-gate.sh` local y ejecución remota.

### F6 — Publicación

- **Objetivo:** dejar el proyecto usable y distribuible.
- **Entregables:** push de los tres repos, tag `v0.1.0`, README con quickstart.
- **Aceptación:** `git ls-remote` muestra main y tag; documentación publicada.
- **Verificación:** `git ls-remote origin`, `gh repo view`.

## 5. Pilares de calidad

| Pilar | Implementación | Evidencia |
|---|---|---|
| **Monitorear** | `ruststack status`, `doctor`, workflow semanal, `--fail-on-stale` | salida CLI + CI |
| **Medir** | métricas JSONL por ejecución (`duración`, contadores, errores) | `.ruststack/metrics.jsonl` |
| **Trazar** | spans `tracing` por comando y por fuente (`RUSTSTACK_LOG`) | stderr estructurado |
| **Observar** | reportes `--json`, `INDEX.md`, `status` de frescura y versiones de crates | stdout + lockfile |
| **Testear** | unit + integración + evals + lint + quality gate | `cargo test`, `ruststack eval`, `ruststack lint` |

## 6. Pipeline de conocimiento

1. `sources.toml` declara fuentes canónicas (`raw-git`, `http`, `crates-api`).
2. `ruststack fetch` clona/descarga, normaliza, hashea y actualiza el lock.
3. `ruststack index` regenera `INDEX.md` y `llms.txt`.
4. `sync.yml` semanal abre un PR con el diff.
5. Revisión humana → merge. Nunca auto-merge.

## 7. Definition of Done (MVP)

- [x] `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test` verdes.
- [x] `ruststack validate`, `index --check`, `eval`, `lint`, `doctor` verdes.
- [x] Instalación funcional para los 6 destinos de agente.
- [x] Submódulos de documentación con contenido y commits publicados.
- [x] CI y workflow de sincronización versionados.
- [x] Repo público con tag `v0.1.0`.

## 8. Riesgos y mitigaciones

| Riesgo | Mitigación |
|---|---|
| Prompt injection vía docs descargadas | allowlist de fuentes, PR con revisión, contenido tratado como dato |
| Fuente que cambia de estructura | cada fuente aísla su modo y su entrada; un fallo no detiene las demás |
| Corpus gigante | presupuesto por archivo, `max_file_bytes`, progressive disclosure |
| Deriva de documentación | `stale_after_days`, lockfile, workflow semanal, `status --fail-on-stale` |
| Formatos de agentes cambiantes | adaptadores desacoplados + validador de instalación |
