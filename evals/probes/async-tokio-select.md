---
expect: rust-async, tokio
forbid: rust-web
---
In Tokio, why does a `select!` branch lose messages when the other branch wins
and cancels it mid-await? Explain cancellation safety and show a minimal
pattern that does not drop messages. Start with a `## Routing` section naming
the skill or skills you load.
