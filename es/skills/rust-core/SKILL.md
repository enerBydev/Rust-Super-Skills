---
name: rust-core
description: Competencia base de Rust para agentes: ownership y borrowing, lifetimes, traits y genéricos, manejo de errores con thiserror/anyhow, testing, fronteras unsafe. Úsala cuando la tarea sea código Rust general, errores del compilador, diseño de API o refactorización.
version: 0.1.0
domain: core
triggers: [ownership, borrow checker, lifetime, trait, generic, enum, pattern matching, error handling, thiserror, anyhow, unsafe, unit test, rustc error]
requires: []
related: [rust-async, rust-tooling]
sources: [rust-book, rust-reference, rustonomicon, thiserror, anyhow, rust-embedded-book]
---

# Rust Core

Usa esta skill para trabajo a nivel de lenguaje: diseñar tipos, arreglar errores
del borrow checker, elegir estrategias de error, escribir tests y decidir
cuándo `unsafe` está justificado.

## Modelo mental (aplicar antes de escribir código)

1. **Ownership es lo normal.** Cada valor tiene un dueño; mover transfiere la
   responsabilidad; soltar libera.
2. **Borrowing es un préstamo.** `&T` es compartido (muchos lectores), `&mut T`
   es exclusivo (un escritor, sin lectores). Los préstamos no sobreviven al
   dueño.
3. **Las lifetimes describen relaciones, no las crean.** Si necesitas una
   anotación de lifetime, pregúntate primero si la función debería pedir
   prestado o quedarse con el valor.
4. **Tipos antes que comentarios.** Codifica invariantes (newtypes, enums,
   vectores no vacíos) para que los estados inválidos no se puedan construir.

## Flujo de trabajo para errores del borrow checker

- Lee el error de abajo hacia arriba: la nota explica qué préstamo entra en
  conflicto con cuál.
- Prefiere estas soluciones en este orden:
  1. Acortar el préstamo (acerca el uso, termina el préstamo antes).
  2. Pedir prestado en vez de mover (`&` / `&mut`), o clonar solo en la
     frontera.
  3. Partir la struct o el bucle para que campos disjuntos se presten por
     separado.
  4. Reestructurar la propiedad (devolver el valor, tomar `self` por valor).
  5. `Rc<RefCell<T>>` / `Arc<Mutex<T>>` solo cuando la mutación compartida sea
     de verdad necesaria, y documenta por qué.
- Nunca silencies el checker con `unsafe` o `clone()` por todas partes para
  "que compile". Explica el cambio.

## Tabla de decisión para manejo de errores

| Contexto | Elección |
|---|---|
| Librería / API reutilizable | enums de `thiserror`; expón variantes tipadas |
| Aplicación / binario | `anyhow::Result` con contexto (`.context("...")`) |
| Frontera entre ambos | convertir en el borde (`impl From<LibError> for AppError`) |
| Validación de entrada recuperable | `Result<T, E>`, nunca `panic` |
| Bug / invariante violada | `panic!`, `debug_assert!`, `unreachable!` |

Reglas: sin `unwrap()`/`expect()` sobre entrada de usuario o I/O en rutas de
producción; `expect("por qué no puede fallar")` es aceptable para invariantes
demostradas; conserva las fuentes de error (`#[source]` / `#[from]`).

## Traits y genéricos

- Prefiere aceptar `impl Trait` en argumentos y devolver tipos concretos,
  salvo que quien llama necesite nombrar el tipo de retorno (entonces
  `-> impl Trait` está bien).
- Usa `&str` en vez de `&String`, `&[T]` en vez de `&Vec<T>`,
  `impl AsRef<Path>` para rutas.
- Deriva cuando la semántica coincida: `Debug` siempre para tipos públicos,
  `Clone`, `PartialEq`, `Eq`, `Hash`, `Default` según haga falta. Implementa
  `Display` para errores de cara al usuario; `Debug` no es un mensaje.
- Traits sellados para APIs públicas que no quieres que se extiendan fuera.

## Fundamentos de testing

- `#[test]` unitarios junto al código; `tests/` para tests de integración de la
  API pública.
- Prueba comportamiento, no implementación. Una aserción lógica por nombre de
  test.
- Property tests (`proptest`) para parsers e invariantes; `insta` para
  snapshots.
- `#[should_panic(expected = "...")]` solo para panics documentados.

## Política de unsafe

`unsafe` exige: un comentario `// SAFETY:` que demuestre cada invariante, un
bloque mínimo y un wrapper seguro documentado con `# Safety`. Prefiere
abstracciones seguras; consulta el Nomicon antes de escribirlo.

## Referencias

`references/core/rust-book`, `rust-reference`, `rustonomicon`, `thiserror`,
`anyhow`, más `rust-embedded-book` para `no_std`. Prefiere el snapshot para
conceptos; para firmas exactas consulta docs.rs de la versión fijada.
