---
name: rust-blockchain
description: Blockchain and smart-contract Rust: deterministic state machines, transaction signing and verification, replay protection, integer arithmetic, key handling and adversarial inputs. Use when the task involves on-chain programs, wallets, signers, Solana/Ethereum/Substrate-style code or cryptographic transaction flows.
version: 0.1.0
domain: web
triggers: [blockchain, smart contract, solana, ethereum, substrate, wallet, transaction, signer, on-chain, consensus]
requires: [rust-core]
related: [rust-web, rust-security]
sources: [rust-book, axum, serde]
---

# Rust Blockchain

Use this skill for code where a bug is money and every input is adversarial.

## Mental model

- A chain is a **replicated deterministic state machine**: the same
  transaction applied to the same state must produce byte-identical results
  on every node. No wall-clock, no randomness, no float, no hash-map iteration
  order.
- **Accounts and keys are the security boundary.** Whoever holds the private
  key authorizes the state transition.
- **Transactions are untrusted messages**: verify signature, nonce/blockhash,
  fee, program id and account ownership before touching state.
- **Replay protection is mandatory**: chain id, nonce or recent blockhash with
  expiry.
- Compute is metered: unbounded loops or allocation can drain funds.

## Golden path: sign and verify a message

```rust
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
struct Transfer {
    chain_id: u64,
    nonce: u64,
    to: String,
    amount: u64,
}

fn validate(transfer: &Transfer, expected_chain: u64, current_nonce: u64) -> Result<(), String> {
    if transfer.chain_id != expected_chain {
        return Err("wrong chain".into());
    }
    if transfer.nonce != current_nonce {
        return Err("replayed or out-of-order nonce".into());
    }
    if transfer.amount == 0 {
        return Err("empty transfer".into());
    }
    let next = transfer
        .amount
        .checked_add(0)
        .ok_or("amount overflow")?;
    let _ = next;
    Ok(())
}
```

Rules:
- Serialize the **exact** bytes that get signed; never re-serialize with a
  different library/version before verifying.
- Use `checked_add`/`checked_mul` (or `saturating_*` deliberately) for balances;
  overflow is how chains get drained.
- Verify the signer matches the account owner, and that the account is owned
  by the expected program.
- Derive addresses/program ids from the runtime, not from user input.
- Keep state changes atomic: validate everything, then write.

## Keys and secrets

- Never log or `Debug`-print secret keys; wrap them in a type with a redacted
  `Debug`.
- Use hardware wallets / KMS for production keys; zeroize memory when the
  threat model requires it.
- Distinguish signing keys from viewing/encryption keys.

## Testing

- Property tests for arithmetic invariants (`amount <= balance` after a
  transfer).
- Fuzz the transaction parser with arbitrary bytes.
- Golden tests with fixed keys and serialized transactions; assert the exact
  signed bytes, not only the boolean result.
- Test replay: apply the same transaction twice and expect the second to fail.

## Common pitfalls

| Symptom | Cause | Fix |
|---|---|---|
| Funds drained | unchecked arithmetic | `checked_*` everywhere |
| Replay | no nonce/chain id | bind both into the signed payload |
| Signature bypass | verifying a different serialization | sign/verify identical bytes |
| Nondeterministic state | hash-map iteration | `BTreeMap` / sorted keys |
| Account confused with attacker | unchecked owner | verify owner + discriminator |
| DoS | unbounded loop/alloc | cap accounts, compute budget |

## References

`references/web/axum` (HTTP RPC surfaces), `web/serde` (canonical
serialization), `core/rust-book` (ownership and error handling). Chain-specific
SDKs (Solana, Ethereum, Substrate) are not in the snapshot yet: check docs.rs
for the pinned version.
