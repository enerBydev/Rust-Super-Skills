---
name: rust-core
description: Core Rust language competence for agents: ownership and borrowing, lifetimes, traits and generics, error handling with thiserror/anyhow, testing, unsafe boundaries. Use when the task is general Rust code, compiler errors, API design or refactoring.
version: 0.1.0
domain: core
triggers: [ownership, borrow checker, lifetime, trait, generic, enum, pattern matching, error handling, thiserror, anyhow, unsafe, unit test, rustc error]
requires: []
related: [rust-async, rust-tooling]
sources: [rust-book, rust-reference, rustonomicon, thiserror, anyhow, rust-embedded-book]
---

# Rust Core

Use this skill for language-level work: designing types, fixing borrow-checker
errors, choosing error strategies, writing tests, and deciding when `unsafe`
is justified.

## Mental model (apply before writing code)

1. **Ownership is the default.** Every value has one owner; moving transfers
   responsibility; dropping frees.
2. **Borrowing is a loan.** `&T` is shared (many readers), `&mut T` is
   exclusive (one writer, no readers). Loans cannot outlive the owner.
3. **Lifetimes describe relationships, they do not create them.** If you need
   a lifetime annotation, first ask whether the function should borrow or own.
4. **Types over comments.** Encode invariants (newtypes, enums, non-empty
   vectors) so invalid states cannot be constructed.

## Workflow for borrow-checker errors

- Read the error bottom-up: the note explains which borrow conflicts with which.
- Prefer these fixes in order:
  1. Shorten the borrow (move the use closer, end the borrow earlier).
  2. Borrow instead of move (`&` / `&mut`), or clone only at a boundary.
  3. Split the struct or the loop so disjoint fields borrow separately.
  4. Restructure ownership (return the value, take `self` by value).
  5. `Rc<RefCell<T>>` / `Arc<Mutex<T>>` only when shared mutation is genuinely
     required, and document why.
- Never silence the checker with `unsafe` or `clone()` everywhere to "make it
  compile". Explain the change.

## Error handling decision table

| Context | Choice |
|---|---|
| Library / reusable API | `thiserror` enums; expose typed variants |
| Application / binary | `anyhow::Result` with context (`.context("...")`) |
| Boundary between them | Convert at the edge (`impl From<LibError> for AppError`) |
| Recoverable input validation | `Result<T, E>`, never panic |
| Bug / invariant violation | `panic!`, `debug_assert!`, `unreachable!` |

Rules: no `unwrap()`/`expect()` on user input or I/O in production paths;
`expect("why this cannot fail")` is acceptable for proven invariants; preserve
error sources (`#[source]` / `#[from]`).

## Traits and generics

- Prefer accepting `impl Trait` in arguments and returning concrete types,
  unless callers need to name the return type (then `-> impl Trait` is fine).
- Use `&str` over `&String`, `&[T]` over `&Vec<T>`, `impl AsRef<Path>` for paths.
- Derive when semantics match: `Debug` always for public types, `Clone`,
  `PartialEq`, `Eq`, `Hash`, `Default` as needed. Implement `Display` for user
  facing errors; `Debug` is not a message.
- Sealed traits for public APIs you do not want extended downstream.

## Testing basics

- `#[test]` units next to the code; `tests/` for public API integration tests.
- Test behavior, not implementation. One logical assertion per test name.
- Property tests (`proptest`) for parsers and invariants; `insta` for snapshots.
- `#[should_panic(expected = "...")]` only for documented panics.

## Unsafe policy

`unsafe` requires: a `// SAFETY:` comment proving each invariant, a minimal
block, and a safe wrapper documented with `# Safety`. Prefer safe
abstractions; reach for the Nomicon before writing it.

## References

`references/core/rust-book`, `rust-reference`, `rustonomicon`, `thiserror`,
`anyhow`, plus `rust-embedded-book` for `no_std`. Prefer the snapshot for
concepts; for exact signatures check docs.rs of the pinned version.
