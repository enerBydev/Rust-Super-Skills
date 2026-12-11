---
name: rust-macros
description: Declarative and procedural macros in Rust: macro_rules patterns, derive/attribute/function-like proc macros, hygiene, spans and error reporting, testing with trybuild. Use when the task involves writing or debugging macros, reducing boilerplate with derive, or generating code at compile time.
version: 0.1.0
domain: core
triggers: [macro, macro_rules, proc macro, derive, attribute macro, hygiene, quote, syn, tt, compile-time codegen]
requires: [rust-core]
related: [rust-tooling, rust-ffi]
sources: [rust-book, rust-reference, cargo-book]
---

# Rust Macros

Use this skill to decide between a function, a generic, and a macro, and to
write macros that fail with useful errors instead of unreadable ones.

## Mental model

- **Prefer functions and generics.** Reach for a macro only when you need
  syntax (new control flow, variadic arguments), a derive, or code generated
  from names that generics cannot express.
- `macro_rules!` matches **token trees** and expands textually. Hygiene keeps
  local variables introduced by the macro separate from call-site names.
- Proc macros run as compiler plugins: they receive a `TokenStream` and return
  one. They must live in their own crate with `proc-macro = true`.
- Every macro is a compile-time API: once published, its matching rules are
  semver-sensitive.

## Golden path: declarative macro

```rust
macro_rules! hashmap {
    () => { std::collections::HashMap::new() };
    ($($key:expr => $value:expr),+ $(,)?) => {{
        let mut map = std::collections::HashMap::new();
        $( map.insert($key, $value); )+
        map
    }};
}

fn main() {
    let scores = hashmap! { "a" => 1, "b" => 2 };
    assert_eq!(scores.len(), 2);
}
```

Rules:
- Match specific arms before generic ones; the first matching arm wins.
- Use fragment specifiers deliberately: `expr`, `ty`, `pat`, `ident`, `tt`,
  `path`, `literal`, `item`, `stmt`, `block`. Prefer `tt` for recursive rules
  that must accept arbitrary syntax.
- Put `$(,)?` in the last arm to accept a trailing comma.
- Wrap expansion in `{{ ... }}` when it declares local variables, so the
  macro evaluates to one expression.

## Golden path: proc-macro crate

```text
my-derive/
├── Cargo.toml        # [lib] proc-macro = true
└── src/lib.rs        # #[proc_macro_derive(...)] / #[proc_macro_attribute] / #[proc_macro]
```

```rust
// Cargo.toml: syn = { version = "2", features = ["full"] }, quote = "1"
use proc_macro::TokenStream;
use quote::quote;
use syn::{parse_macro_input, DeriveInput};

#[proc_macro_derive(Describe)]
pub fn describe(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = input.ident;
    quote! {
        impl Describe for #name {
            fn describe() -> &'static str { stringify!(#name) }
        }
    }
    .into()
}
```

Rules:
- Parse with `syn::parse_macro_input!` so syntax errors become spans pointing
  at the user's tokens.
- Emit errors with `syn::Error::new_spanned(tokens, "message").to_compile_error()`;
  never `panic!` in a proc macro.
- Keep generated code `#[doc(hidden)]` where appropriate and avoid leaking
  private types in public expansions.
- Preserve spans from user tokens (`#ident`, `quote_spanned!`) so errors point
  at the right place.

## Testing macros

- `cargo expand` (or `cargo rustc -- -Zunpretty=expanded` on nightly) to see the
  expansion.
- `trybuild` for compile-fail tests: assert both the failure and the message.
- Unit-test `macro_rules!` by invoking them from a normal `#[test]`.
- Test hygiene: call the macro from a scope that defines a variable with the
  same name the macro uses internally.

## Common pitfalls

| Symptom | Cause | Fix |
|---|---|---|
| `no rules expected the token` | arm too specific or ordering | add a `tt` arm, reorder |
| `expected expression, found statement` | expansion is a statement | wrap in `{{ }}` |
| Error points at macro definition | spans lost | use `quote_spanned!` / `new_spanned` |
| Slow builds | heavy `syn` features everywhere | enable only needed features |
| Macro works in crate, not downstream | hygiene / unqualified paths | use `$crate::` and absolute paths |
| Derive breaks on generics | ignoring `input.generics` | `let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();` |

## References

`references/core/rust-book` (macros chapter), `rust-reference` (macro
grammar and hygiene), `cargo-book` (proc-macro crate setup).
