---
name: rust-embedded
description: Embedded Rust: no_std setup, panic handlers, HAL traits, Embassy async executors, interrupts and shared state, memory layout and defmt logging. Use when the target is a microcontroller, a no_std firmware or a bare-metal board (Cortex-M, ESP32, RISC-V).
version: 0.1.0
domain: core
triggers: [embedded, no_std, microcontroller, cortex-m, esp32, embassy, async embedded, hal, gpio, i2c, spi, interrupt, defmt, firmware]
requires: [rust-core]
related: [rust-async, rust-ffi]
sources: [rust-embedded-book, embassy, rustonomicon]
---

# Rust Embedded

Use this skill for firmware and `no_std` targets where memory, interrupts and
binary size are first-class constraints.

## Mental model

- **`no_std` means no `std`**: `core` is always available, `alloc` only with a
  global allocator, `std` only on targets with an OS.
- **The linker script is the memory map**: `memory.x` defines FLASH/RAM; a
  wrong map is a crash or a bricked upload, not a type error.
- **Interrupts are preemption**: any shared mutable state needs
  `critical-section`, atomics or a `Mutex` from the HAL.
- **Async embedded hides the executor**: Embassy drives futures from
  interrupts; blocking inside a task starves everything else.
- **Panics must be defined**: `panic-halt`, `panic-probe` or `defmt` panic,
  chosen explicitly.

## Golden path: Embassy firmware

```rust
#![no_std]
#![no_main]

use defmt::{info, unwrap};
use embassy_executor::Spawner;
use embassy_time::{Duration, Timer};
use {defmt_rtt as _, panic_probe as _};

#[embassy_executor::task]
async fn blink(led: embassy_nrf::gpio::Output<'static>) {
    let mut led = led;
    loop {
        led.toggle();
        Timer::after(Duration::from_millis(500)).await;
    }
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = embassy_nrf::init(Default::default());
    let led = embassy_nrf::gpio::Output::new(
        p.P0_13,
        embassy_nrf::gpio::Level::Low,
        embassy_nrf::gpio::OutputDrive::Standard,
    );
    info!("starting blink");
    unwrap!(spawner.spawn(blink(led)));
}
```

Rules:
- Pick a supported target triple and add it with `rustup target add`;
  `.cargo/config.toml` sets `target`, `runner` (probe-rs) and link flags.
- Use the HAL's typed peripherals (`p.P0_13`) instead of raw registers.
- Share state with `static Mutex<CriticalSectionRawMutex, RefCell<T>>`
  (`embassy-sync`) or atomics; never `static mut`.
- Keep ISR handlers short: signal a task/channel, do work in the task.
- Use `defmt` + `defmt-rtt`/`probe-rs` for logs; they cost flash, so gate
  verbose levels per profile.

## Bare-metal checklist

- [ ] `#![no_main]` + `#[entry]` (or `#[embassy_executor::main]`).
- [ ] Panic handler defined.
- [ ] `memory.x` matches the board; `build.rs` copies it to the linker.
- [ ] Heap only if required, with a measured size; prefer static buffers.
- [ ] Watchdog configured and fed.
- [ ] `cortex-m-rt` / HAL init before touching peripherals.

## Common pitfalls

| Symptom | Cause | Fix |
|---|---|---|
| Hangs in first await | blocking call in async task | use async HAL APIs |
| Random corruption | `static mut` shared with ISR | `Mutex`/atomics/critical section |
| Hard fault at boot | wrong memory.x or stack size | check linker map and `_stack_start` |
| Flash overflow | debug logs / monomorphization | release profile, `opt-level = "s"`, strip |
| Works with debugger only | timing dependency | avoid busy waits, use timers |
| Can't format floats | `no_std` formatting limits | `defmt` or a float formatter crate |

## Testing

- Host-test pure logic in a normal crate with `#[cfg(test)]`.
- `probe-rs run` / `defmt` for on-target smoke tests; QEMU for CI if the board
  is not available.
- Measure stack usage (`cargo-call-stack` or `-Z emit-stack-sizes`) for deep
  call chains.

## References

`references/core/rust-embedded-book`, `core/embassy` (async executor and HAL
overview), `rustonomicon` (unsafe/volatile). Exact pin names depend on the chip
HAL version: check docs.rs for the pinned crate.
