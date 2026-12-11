# Auditoría por skill (checklist)

> **Estado: pendiente de revisión humana.** Ninguna fila está firmada todavía.
> Esta checklist vive en el repo público como plantilla; la firma original se
> archiva en el repo interno (`docs/internal`) según el backlog B8.

## Cómo se audita una skill

Para cada skill, una persona revisora comprueba:

1. **Disparadores**: `triggers` cubre las señales reales de la tarea y no
   dispara en tareas de otro dominio (`ruststack route "<tarea>"`).
2. **Fuentes**: cada id de `sources` existe en `sources/sources.toml`, está
   habilitado y su snapshot en `references/` respalda las afirmaciones.
3. **Contenido**: mental model, camino dorado y pitfalls son correctos contra
   las referencias citadas (no contra memoria del modelo).
4. **Ejemplos**: los bloques `rust` compilan o están marcados como pseudo-código;
   los `rust,compile` compilan de verdad (`ruststack lint`).
5. **Caso golden**: `evals/golden.toml` tiene al menos un caso que espera los
   triggers principales de la skill.
6. **Firma**: nombre de la persona revisora y fecha en la tabla.

## Registro

| Skill | Dominio | Disparadores | Fuentes | Contenido | Ejemplos | Golden | Revisor/a | Fecha |
|---|---|---|---|---|---|---|---|---|
| rust-core | core | ☐ | ☐ | ☐ | ☐ | ☐ | pendiente | — |
| rust-async | async | ☐ | ☐ | ☐ | ☐ | ☐ | pendiente | — |
| rust-web | web | ☐ | ☐ | ☐ | ☐ | ☐ | pendiente | — |
| dioxus | ui | ☐ | ☐ | ☐ | ☐ | ☐ | pendiente | — |
| rust-data | data | ☐ | ☐ | ☐ | ☐ | ☐ | pendiente | — |
| rust-tooling | tooling | ☐ | ☐ | ☐ | ☐ | ☐ | pendiente | — |
| rust-macros | core | ☐ | ☐ | ☐ | ☐ | ☐ | pendiente | — |
| rust-performance | core | ☐ | ☐ | ☐ | ☐ | ☐ | pendiente | — |
| rust-ffi | core | ☐ | ☐ | ☐ | ☐ | ☐ | pendiente | — |
| rust-security | web | ☐ | ☐ | ☐ | ☐ | ☐ | pendiente | — |
| rust-games | ui | ☐ | ☐ | ☐ | ☐ | ☐ | pendiente | — |
| rust-embedded | core | ☐ | ☐ | ☐ | ☐ | ☐ | pendiente | — |
| rust-ml | data | ☐ | ☐ | ☐ | ☐ | ☐ | pendiente | — |
| rust-blockchain | web | ☐ | ☐ | ☐ | ☐ | ☐ | pendiente | — |

> Las skills creadas después de la última auditoría se añaden a esta tabla en
> el mismo PR que las introduce y quedan pendientes hasta su revisión.
