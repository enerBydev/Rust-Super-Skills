# Rust-Super-Skills en español

Traducción **parcial** del pack. El contrato de frontmatter se mantiene igual
(`name`, `domain`, `triggers`, `sources`...): solo se traduce el contenido
legible por personas y agentes.

## Estado de la traducción

| Skill | Estado |
|---|---|
| `rust-core` | ✅ traducida (`es/skills/rust-core/SKILL.md`) |
| `rust-async` | ✅ traducida (`es/skills/rust-async/SKILL.md`) |
| `rust-web` | ❌ pendiente |
| `rust-data` | ❌ pendiente |
| `rust-tooling` | ❌ pendiente |
| `dioxus` | ❌ pendiente |

Documentación: el `README.md` raíz y `CONTRIBUTING.md` siguen pendientes de
traducción. `docs/public` todavía no tiene contenido textual propio.

## Reglas para las traducciones

- No traducir identificadores de código, nombres de crates ni rutas.
- Mantener las tablas y los bloques de código idénticos al original.
- Si el original cambia, la traducción se actualiza en el mismo PR o se marca
  como desactualizada.
- Las traducciones no se validan con `ruststack validate` (que solo recorre
  `skills/`); revisar a mano que el frontmatter siga siendo válido.
