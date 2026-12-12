---
name: rust-security
description: Secure Rust services: trust boundaries, input validation, secrets handling, password hashing, JWT/session verification, SQL injection prevention, authz checks, TLS and dependency auditing. Use when the task involves authentication, authorization, untrusted input, cryptography or a security review.
version: 0.1.0
domain: web
triggers: [security, authentication, authorization, jwt, password, hashing, secrets, injection, sql injection, xss, csrf, tls, untrusted input, sandbox]
requires: [rust-core]
related: [rust-web, rust-ffi]
sources: [axum, serde, sqlx, rustonomicon]
---

# Rust Security

Use this skill for any code that handles untrusted input, credentials or
authorization decisions.

## Mental model

1. **Name the trust boundary.** Everything crossing it is data: HTTP bodies,
   headers, query strings, cookies, files, database rows written by others,
   environment variables.
2. **Validate at the edge, encode at the sink.** Parse into a strict typed
   form once (`serde` with `deny_unknown_fields`, length limits), then encode
   for the destination (SQL bind, HTML escape, shell-free APIs).
3. **Authorization is not authentication.** A valid session does not mean the
   user may touch that resource: check ownership/permission per action.
4. **Secrets are radioactive.** Never log them, never put them in error
   messages, zero them when dropped if the threat model requires it.
5. **Cryptography is a dependency decision, not an implementation task.**
   Use audited crates; never write your own primitive.

## Golden path: authenticated handler

```rust
use axum::{extract::State, http::StatusCode, Json};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    email: String,
    password: String,
}

#[derive(Serialize)]
struct Session {
    token: String,
}

async fn login(
    State(state): State<AppState>,
    Json(body): Json<Login>,
) -> Result<Json<Session>, StatusCode> {
    if body.email.len() > 320 || body.password.len() > 1024 {
        return Err(StatusCode::BAD_REQUEST);
    }
    // Parameterized query: never format user input into SQL.
    let user = sqlx::query_as::<_, (i64, String)>(
        "select id, password_hash from users where email = $1",
    )
    .bind(&body.email)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .ok_or(StatusCode::UNAUTHORIZED)?;

    let parsed = password_hash::PasswordHash::new(&user.1)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if parsed.verify(&body.password).is_err() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(Json(Session { token: issue_token(user.0) }))
}
```

Rules:
- Hash passwords with Argon2id (or bcrypt/scrypt via `password-hash`); compare
  with the library's constant-time verify.
- JWTs: pin the algorithm, verify signature, `exp`, `nbf`, `iss`, `aud`; never
  trust the `alg` field from the token.
- Cookies: `HttpOnly`, `Secure`, `SameSite=Lax/Strict`; rotate sessions on
  login; store server-side sessions hashed.
- SQL: always bind parameters (`sqlx::query!`, `query_as`). Dynamic
  identifiers (table/column names) must come from an allowlist, not input.
- File paths: canonicalize and verify the result is inside the allowed root
  (`Path::starts_with` after canonicalization).
- Deserialization: avoid `bincode`/`serde_json` of untrusted huge payloads;
  enforce body size limits at the server.
- Errors: return a generic message to clients, log details server-side
  without secrets.

## Authorization checklist

- [ ] Every route has an explicit auth requirement (default deny).
- [ ] Object-level checks (`user_id == resource.owner_id`) on read/write.
- [ ] Admin actions check roles server-side, not in the UI.
- [ ] Tokens are short-lived; refresh tokens are revocable.
- [ ] Rate limits on login, password reset and expensive endpoints.

## Dependencies and supply chain

- `cargo audit` and `cargo deny check` in CI (`deny.toml` for licenses and
  bans).
- Minimize features; audit new crates (maintainers, activity, unsafe usage).
- Pin `Cargo.lock` for binaries; review lockfile diffs in dependency PRs.

## Common pitfalls

| Symptom | Cause | Fix |
|---|---|---|
| SQL injection | `format!` into a query | bind parameters |
| XSS | user data rendered as HTML | escape at the template layer |
| Timing leak | `==` on secrets/hashes | constant-time compare |
| Privilege escalation | authn without authz | per-object permission check |
| Leaked token in logs | `#[derive(Debug)]` on secret types | redact `Debug`, `SecretString` |
| Weak reset flow | predictable tokens | random ≥128-bit, single use, expiry |
| CSRF | cookie auth without token | SameSite + CSRF token |

## References

`references/web/axum` (extractors and middleware), `serde` (strict parsing),
`data/sqlx` (parameterized queries), `core/rustonomicon` (unsafe and memory
safety when validating buffers).
