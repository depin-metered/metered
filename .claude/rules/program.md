---
paths:
  - "programs/**/src/**/*.rs"
---

# On-chain program rules

- No `unwrap()`, `expect()` or `panic!` in program code. Return `MeteredError` via `ProgramError::Custom`.
- No floats. All arithmetic with `checked_add/sub/mul/div`; map `None` to `MeteredError::MathOverflow`.
- Validate every account at the top of the processor, in this order: key or PDA (with stored bump via `create_program_address`), owner, signer, writable, account_type discriminator, mint.
- Re-derive PDAs from stored bumps. Use `find_program_address` only when creating the account.
- Token CPIs: check the token program account equals `spl_token::id()` before invoking. Use `invoke_signed` with the exact seeds from `docs/program-spec.md`.
- Closing an account: move all lamports out, then `assign` to the system program and `resize(0)` (or zero the data). Close token accounts with `close_account` CPI.
- Keep `lib.rs` to the entrypoint. One processor file per instruction.
- Avoid `msg!` with formatting in hot paths; it costs compute. Use it for errors only.
- Any field layout change must update `docs/program-spec.md` in the same change.
