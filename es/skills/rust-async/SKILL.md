---
name: rust-async
description: Rust asíncrono con Tokio y futures: elección de runtime, spawn, canales, select, seguridad ante cancelación, trabajo bloqueante, estado compartido y streams. Úsala cuando la tarea implique funciones async, Tokio, concurrencia, carreras, deadlocks o backpressure.
version: 0.1.0
domain: async
triggers: [async, await, tokio, future, spawn, channel, mpsc, select, cancellation, join, mutex, rwlock, stream, backpressure, deadlock, Send, Sync]
requires: [rust-core]
related: [rust-web, rust-data]
sources: [async-book, tokio-tutorial, tokio-crate]
---

# Rust Async

Usa esta skill para diseñar y depurar concurrencia en Rust asíncrono.

## Modelo mental

- Un `Future` es una máquina de estados perezosa: nada se ejecuta hasta que un
  executor lo sondea.
- `.await` cede la tarea; no bloquea el hilo.
- El runtime (Tokio) planifica muchas tareas sobre un pool pequeño de hilos.
  **Nunca bloquees un hilo worker** (`std::thread::sleep`, I/O síncrono,
  trabajo pesado de CPU): usa `spawn_blocking` o `tokio::task::yield_now` +
  troceado.
- `Send + 'static` es el precio de `tokio::spawn`. El trabajo prestado usa
  `scope` (Tokio) o concurrencia estructurada.

## Camino dorado: aplicación Tokio

```rust
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Job>(100);
    let worker = tokio::spawn(async move {
        while let Some(job) = rx.recv().await {
            process(job).await;
        }
    });
    tx.send(Job::default()).await?;
    drop(tx);              // cierra el canal para que el worker termine
    worker.await?;
    Ok(())
}
```

Reglas:
- Elige el sabor del runtime explícitamente: `#[tokio::main]` (multi-hilo)
  para servidores, `flavor = "current_thread"` para tests/CLIs deterministas.
- ¿Mantener locks a través de `.await`? `std::sync::Mutex` solo vale si no
  ocurre ningún await con el lock tomado; si no, usa `tokio::sync::Mutex` y
  mantén el guard poco tiempo. Prefiere paso de mensajes a locks compartidos.
- `select!` **no es seguro ante cancelación** salvo que cada rama lo sea. Una
  rama es cancellation-safe si al soltar su future no se pierden datos (p. ej.
  `mpsc::Receiver::recv`, `TcpStream::accept`). Si no lo es, envuélvela con
  `tokio::spawn` o usa `join!`.
- Apagado: usa `CancellationToken` (tokio-util) o un canal broadcast, espera a
  todas las tareas y después suelta el runtime. Nunca `abort()` tareas
  arbitrarias que tengan write locks.
- Acota todas las colas (`mpsc::channel(capacity)`, `Semaphore`) para tener
  backpressure; los canales sin límite son una fuga de memoria bajo carga.

## Trampas comunes

| Síntoma | Causa | Arreglo |
|---|---|---|
| `future cannot be sent between threads safely` | tipo no-`Send` retenido a través de `.await` | acorta el scope, usa `spawn_blocking`, elige tipos `Send` |
| Deadlock al apagar | el sender no se suelta / el worker nunca ve el cierre | suelta los senders, usa un token de cancelación |
| La tarea desaparece en silencio | `JoinHandle` soltado sin await | conserva los handles, haz join o abort explícito |
| Lento bajo carga | bloqueo dentro de async | `spawn_blocking`, descarga la CPU |
| `select!` pierde mensajes | rama no cancellation-safe | `spawn` de la rama o usa `join!` |

## Testing async

- `#[tokio::test]` para tests unitarios; `#[tokio::test(flavor = "multi_thread", worker_threads = 2)]` para carreras.
- Usa `tokio::time::pause()` + `advance()` para probar timeouts de forma determinista.
- Usa `tokio::sync::oneshot` para esperar resultados de test; evita sleeps arbitrarios.

## Referencias

`references/async/async-book`, `tokio-tutorial`; fija versiones con los
metadatos de `tokio-crate` de crates.io.
