---
name: rust-ffi
description: Foreign function interfaces in Rust: extern "C" ABI, repr(C) layouts, ownership transfer across the boundary, panic and string handling, bindgen/cbindgen, and safe wrappers. Use when calling C from Rust or exposing Rust to C, Python, Node or another language.
version: 0.1.0
domain: core
triggers: [ffi, extern, cbindgen, bindgen, repr(C), no_mangle, ABI, pyo3, napi, unsafe extern, C interop]
requires: [rust-core]
related: [rust-embedded, rust-security]
sources: [rustonomicon, rust-reference, unsafe-code-guidelines]
---

# Rust FFI

Use this skill when data crosses a language boundary. Every FFI function is an
`unsafe` contract: the goal is a tiny unsafe surface with a safe wrapper.

## Mental model

- The ABI is the contract, not the types: `extern "C"` fixes calling
  convention and layout rules. `#[repr(C)]` fixes field order and padding.
- Ownership must be explicit on both sides: who allocates, who frees, with
  which allocator.
- Rust panics must never unwind into foreign code; foreign code must never
  violate Rust's aliasing or validity rules.
- `String`, `Vec<T>`, `&str`, `Option<T>` and trait objects are **not** FFI-safe.
  Pass pointers + length, or `repr(C)` structs.

## Golden path: expose a Rust function to C

```rust
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

#[repr(C)]
pub struct Config {
    pub retries: u32,
    pub verbose: bool,
}

/// # Safety
/// `name` must be a valid NUL-terminated C string owned by the caller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn greet(name: *const c_char, cfg: *const Config) -> *mut c_char {
    if name.is_null() || cfg.is_null() {
        return std::ptr::null_mut();
    }
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    let cfg = unsafe { &*cfg };
    let suffix = if cfg.verbose { " (verbose)" } else { "" };
    match CString::new(format!("hello {name}{suffix}")) {
        Ok(message) => message.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

/// # Safety
/// `ptr` must come from `greet` and be freed exactly once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn greet_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(unsafe { CString::from_raw(ptr) });
    }
}
```

Rules:
- Check every raw pointer for null and every length for overflow before
  creating a slice.
- Return errors as an enum/status code plus an out-parameter, or set
  `errno`-style values; never panic across the boundary.
- Wrap the raw API in a safe Rust module and document `# Safety` for each
  unsafe item.
- Free with the same allocator that allocated: expose explicit `*_free`
  functions instead of relying on the foreign side's `free`.
- Catch panics at the boundary with `std::panic::catch_unwind` if the foreign
  caller cannot tolerate unwinding.

## Calling C from Rust

- Generate bindings with `bindgen` in `build.rs`; do not hand-copy layouts.
- Link with `#[link(name = "foo")]` or a `cc`-built static library in
  `build.rs`.
- Wrap each `extern "C"` call in a safe function that validates inputs and
  converts errors (`std::io::Error::last_os_error`).
- `CStr`/`CString` for C strings, `OsStr` for paths, `std::slice::from_raw_parts`
  only after a null/len check.

## Common pitfalls

| Symptom | Cause | Fix |
|---|---|---|
| Segfault in C caller | Rust `String` passed by value | pass pointer + length |
| Double free | two owners of one allocation | one `*_free`, document it |
| Undefined behavior | `&mut` alias created from a shared pointer | derive references from a single owner |
| Garbage struct fields | missing `#[repr(C)]` | add it and test layout |
| Panic aborts the host | unwind across FFI | `catch_unwind` at the boundary |
| Works in tests, breaks in prod | allocator mismatch | allocate and free on the same side |

## Testing

- Write a small C (or Python) harness that exercises the boundary.
- Run `cargo miri test` for the pure-Rust parts of the wrapper.
- Fuzz the parsing side with arbitrary byte strings.
- Check layout with `std::mem::offset_of!` assertions.

## References

`references/core/rustonomicon` (FFI chapter), `rust-reference` (extern blocks
and ABI), `unsafe-code-guidelines` (validity and aliasing rules).
