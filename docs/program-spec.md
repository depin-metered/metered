# Metered program spec (program core phase)

Status: Dec 12 2026. Design guesses confirmed by the founder on Dec 12 (decimal MB, 0.01 USDC/MB demo price, USDC stake, 10% slash, per-node price, wallet key signs receipts, 88-byte receipt). Dec 13: receipt grows to 96 bytes with a per-node session nonce, to stop replay when a session id is reused. Remaining **GUESS** markers still need confirming.

## Units

- USDC amounts: `u64` micro-USDC (6 decimals). 2 USDC = `2_000_000`.
- Bytes: `u64`. 1 MB = `1_000_000` bytes (decimal MB, not MiB).
- Price: `price_per_mb: u64` micro-USDC. Demo value 0.01 USDC/MB = `10_000`.

## Accounts

All program-owned accounts start with a 1-byte `account_type` discriminator and store their PDA `bump`.

### Config, PDA `["config"]`

| Field | Type | Notes |
|---|---|---|
| account_type | u8 | 1 |
| admin | Pubkey | can update config later |
| usdc_mint | Pubkey | the test USDC mint |
| treasury | Pubkey | USDC token account that receives slashes (Week 5) |
| min_stake | u64 | micro-USDC (stake is in USDC, not SOL) |
| slash_bps | u16 | basis points, must be <= 10_000. Demo value 1000 = 10% |
| challengers | [Pubkey; 3] | default pubkey = empty slot |
| bump | u8 | |
| _reserved | [u8; 64] | |

### Node, PDA `["node", operator]`

| Field | Type | Notes |
|---|---|---|
| account_type | u8 | 2 |
| operator | Pubkey | signs settle and deregister |
| stake_amount | u64 | |
| active_sessions | u32 | deregister requires 0 |
| reputation | u32 | Week 5 counter, 0 for now |
| slashed_total | u64 | Week 5 |
| price_per_mb | u64 | node's advertised price (set per node, copied into each session) |
| bump | u8 | |
| vault_bump | u8 | |
| sessions_opened | u64 | counts every `open_session` on this node; the next session's `nonce`. Never decreases, survives deregister and re-register. |
| deregistered | bool | `true` after `deregister_node` (tombstone). Borsh bool: one byte, 0 or 1. |
| _reserved | [u8; 55] | was 64; 9 bytes now hold `sessions_opened` and `deregistered`, `Node::LEN` unchanged (131) |

The Node account is never closed. `deregister_node` leaves it as a tombstone so `sessions_opened` survives: the Node PDA `["node", operator]` is the same on every registration, and a counter reset would repeat old session nonces and allow receipt replay. The operator does not get the Node's rent back.

Stake vault: SPL token account, PDA `["stake_vault", node]`, authority = node PDA.

### Session, PDA `["session", client, node, session_id_le_bytes]`

| Field | Type | Notes |
|---|---|---|
| account_type | u8 | 3 |
| client | Pubkey | signs receipts with this key (the wallet key, no separate session key) |
| node | Pubkey | Node PDA |
| session_id | u64 | client-chosen, lets one pair have many sessions |
| deposit | u64 | |
| price_per_mb | u64 | copied from Node at open |
| opened_at | i64 | unix ts |
| bump | u8 | |
| escrow_bump | u8 | |
| nonce | u64 | `node.sessions_opened` at open time; unique per node, so it tells apart two sessions at the same PDA (a reused `session_id`) |
| _reserved | [u8; 24] | was 32; 8 bytes now hold `nonce`, `Session::LEN` unchanged (131) |

Escrow: SPL token account, PDA `["escrow", session]`, authority = session PDA.

## Instructions

Instruction data: 1-byte tag + Borsh payload.

| Tag | Name | Signers | Effect |
|---|---|---|---|
| 0 | `init_config { min_stake, slash_bps, challengers }` | admin, payer | Create Config. Once only. See below. |
| 1 | `register_node { stake_amount, price_per_mb }` | operator | Create Node + stake vault, transfer `stake_amount >= min_stake` from operator. |
| 2 | `open_session { session_id, deposit }` | client | Create Session + escrow, transfer `deposit` from client. Node must be registered. Increments `active_sessions` and `sessions_opened`. |
| 3 | `settle_session { cumulative_bytes }` | node operator | Verify ed25519 receipt (below), unless `cumulative_bytes == 0`. Pay node, refund client, close escrow and session. Decrements `active_sessions`. |
| 4 | `deregister_node` | operator | Requires `active_sessions == 0`. Return the vault's whole balance, close the vault, mark the Node `deregistered` (tombstone, not closed). See below. |

Possible later: `close_expired_session` so a client can reclaim escrow if the node never settles **(GUESS: needed before Demo Day? not in this phase)**. The operator side is covered by the 0-byte settle (below): an operator can always clear a session the client never signed for, so a dead or hostile client cannot block `deregister_node`.

### init_config accounts

| # | Account | Signer | Writable | Checks |
|---|---|---|---|---|
| 0 | admin | yes | no | stored as `Config.admin` |
| 1 | payer | yes | yes | pays rent |
| 2 | config | no | yes | PDA `["config"]`; must not already be owned by the program (`AlreadyInitialized`) |
| 3 | usdc_mint | no | no | owned by SPL Token, initialized Mint, 6 decimals (`InvalidMint`) |
| 4 | treasury | no | no | owned by SPL Token, initialized token account, mint == usdc_mint (`InvalidMint`) |
| 5 | token_program | no | no | key == SPL Token program id (`InvalidProgramId`) |
| 6 | system_program | no | no | key == System program id (`InvalidProgramId`) |

Data checks (`InvalidArgument`): `slash_bps <= 10_000`; `min_stake > 0`; non-default `challengers` entries are distinct. `Pubkey::default()` marks an empty challenger slot, so the Week 5 slash check must skip default slots.

PDA creation tolerates a pre-funded address (someone sent lamports to it first): top up to rent exemption, then `allocate` and `assign`, instead of failing in `create_account`. The helper refuses (`AlreadyInitialized`) any target that is not System-owned with empty data.

**GUESS:** whoever calls `init_config` first becomes admin. Fine on devnet if we init right after deploy; before any production deploy, tie admin to the program upgrade authority.

### register_node accounts

| # | Account | Signer | Writable | Checks |
|---|---|---|---|---|
| 0 | operator | yes | yes | pays rent for Node and vault; authority of the source token account |
| 1 | config | no | no | owned by program, `account_type == 1`, key == PDA `["config", bump]` with stored bump |
| 2 | node | no | yes | PDA `["node", operator]`; either does not exist yet, or is a valid Node (`load_node`) with `deregistered == true`. A live Node gives `AlreadyInitialized`. |
| 3 | stake_vault | no | yes | PDA `["stake_vault", node]`; must not already exist (`AlreadyInitialized`). After a deregister it is closed, so it is created again. |
| 4 | operator_token | no | yes | owned by SPL Token, mint == `config.usdc_mint` (`InvalidMint`) |
| 5 | usdc_mint | no | no | key == `config.usdc_mint` (`InvalidMint`) |
| 6 | token_program | no | no | key == SPL Token program id (`InvalidProgramId`) |
| 7 | system_program | no | no | key == System program id (`InvalidProgramId`) |

Data checks: `stake_amount >= config.min_stake` (`StakeTooLow`); `price_per_mb > 0` (`InvalidArgument`). **GUESS:** a zero price is rejected because a free node earns nothing on settle.

Effects, in order: create Node (program-owned, `Node::LEN` = 131 bytes); create the stake vault (owned by SPL Token, 165 bytes) and `initialize_account3(vault, usdc_mint, owner = node PDA)`; `transfer(operator_token -> vault, stake_amount)` signed by operator; write Node with `stake_amount`, `price_per_mb`, `active_sessions = 0`, `reputation = 0`, `slashed_total = 0`, `sessions_opened = 0`, `deregistered = false`, both bumps.

Re-register (Node is a tombstone): the Node is not created again; it is rewritten in place with the new `stake_amount` and `price_per_mb`, `active_sessions = 0`, `deregistered = false`, and **keeps** `sessions_opened`, `reputation` and `slashed_total`. **GUESS:** reputation and slashed total are history of the operator and survive re-registration, so deregistering cannot wipe a slash record. The vault is created and funded as on a first registration.

### deregister_node accounts

| # | Account | Signer | Writable | Checks |
|---|---|---|---|---|
| 0 | operator | yes | yes | signer (`MissingSigner`); key == `node.operator` (`AccountMismatch`); receives the vault's rent |
| 1 | config | no | no | owned by program, `account_type == 1`, key == PDA `["config", bump]` with stored bump |
| 2 | node | no | yes | `load_node` (owner, type, length, stored-bump PDA); `deregistered == false` (`NodeDeregistered`), checked right after loading, before the vault |
| 3 | stake_vault | no | yes | key == PDA `["stake_vault", node, node.vault_bump]` (`InvalidPda`); owned by SPL Token (`InvalidOwner`) |
| 4 | operator_token | no | yes | owned by SPL Token (`InvalidOwner`), mint == `config.usdc_mint` (`InvalidMint`). Receives the stake. |
| 5 | token_program | no | no | key == SPL Token program id (`InvalidProgramId`) |

No instruction data. Data checks: `node.active_sessions == 0` (`NodeHasActiveSessions`). **GUESS:** like settle's payment account, `operator_token` may be any USDC account the operator chooses; the operator signs.

Effects, in order:
1. `balance = TokenAccount::unpack(stake_vault).amount` (the real balance, so dust sent to the vault cannot block the close; it goes to the operator).
2. If `balance > 0`: `transfer(stake_vault -> operator_token, balance)` signed by the node PDA `["node", operator, node.bump]`.
3. `close_account(stake_vault, destination = operator, authority = node PDA)`.
4. Write Node: `stake_amount = 0`, `deregistered = true`; every other field unchanged (`sessions_opened` above all).

**Week 5 (slashing) must respect:** deregister is instant today, so an operator who expects a challenge could 0-byte settle its sessions and withdraw the whole stake before the slash lands. Slashing needs an unbonding delay (deregister starts a challenge window, a later withdraw pays out) or a block while a challenge is open. The slash instruction must refuse a tombstone with `NodeDeregistered`, and must move tokens out of the vault (deregister pays the vault's real balance, so lowering `stake_amount` alone would be refunded).

Settle needs no deregistered check: deregister requires `active_sessions == 0`, and `open_session` refuses a tombstone, so a deregistered node has no sessions.

### open_session accounts

| # | Account | Signer | Writable | Checks |
|---|---|---|---|---|
| 0 | client | yes | yes | pays rent for Session and escrow; authority of the source token account; stored as `Session.client` |
| 1 | config | no | no | owned by program, `account_type == 1`, key == PDA `["config", bump]` with stored bump |
| 2 | node | no | yes | owned by program (`InvalidOwner`), `account_type == 2` and `Node::LEN` (`InvalidAccountType`), key == PDA `["node", node.operator, node.bump]` with stored bump (`InvalidPda`); `deregistered == false` (`NodeDeregistered`) |
| 3 | session | no | yes | PDA `["session", client, node, session_id.to_le_bytes()]`; must not already exist (`AlreadyInitialized`) |
| 4 | escrow | no | yes | PDA `["escrow", session]`; must not already exist (`AlreadyInitialized`) |
| 5 | client_token | no | yes | owned by SPL Token, mint == `config.usdc_mint` (`InvalidMint`) |
| 6 | usdc_mint | no | no | key == `config.usdc_mint` (`InvalidMint`) |
| 7 | token_program | no | no | key == SPL Token program id (`InvalidProgramId`) |
| 8 | system_program | no | no | key == System program id (`InvalidProgramId`) |

Data checks: `deposit > 0` (`InvalidArgument`). **GUESS:** a zero deposit is rejected; it could never pay the node. `session_id` is any u64; uniqueness comes from the PDA. **GUESS:** no minimum deposit and no maximum session length in this phase. **GUESS:** the client may be the node operator itself (no check); harmless, the money only moves between their own accounts.

Effects, in order: create Session (program-owned, `Session::LEN` = 131 bytes); create the escrow (owned by SPL Token, 165 bytes) and `initialize_account3(escrow, usdc_mint, owner = session PDA)`; `transfer(client_token -> escrow, deposit)` signed by client; `node.active_sessions += 1` and `node.sessions_opened += 1` (both checked, `MathOverflow`); write Session with `nonce` = `node.sessions_opened` before the increment, `client`, `node`, `session_id`, `deposit`, `price_per_mb = node.price_per_mb`, `opened_at = Clock::unix_timestamp`, both bumps.

Settle and any later close must move the escrow's **actual** token balance (`TokenAccount::unpack(escrow).amount`), not `Session.deposit`, before `close_account`: anyone can send dust to the escrow, and a non-zero balance blocks the close. `Session.deposit` stays the cap for `amount_owed`; any extra dust is refunded to the client.

### settle_session accounts

| # | Account | Signer | Writable | Checks |
|---|---|---|---|---|
| 0 | operator | yes | no | signer (`MissingSigner`); key == `node.operator` (`AccountMismatch`) |
| 1 | config | no | no | owned by program, `account_type == 1`, key == PDA `["config", bump]` with stored bump |
| 2 | node | no | yes | owned by program, `account_type == 2`, key == PDA `["node", node.operator, bump]` with stored bump; key == `session.node` (`AccountMismatch`) |
| 3 | session | no | yes | owned by program (`InvalidOwner`), `account_type == 3` and `Session::LEN` (`InvalidAccountType`), key == PDA `["session", session.client, session.node, session.session_id.to_le_bytes(), session.bump]` (`InvalidPda`) |
| 4 | escrow | no | yes | key == PDA `["escrow", session, session.escrow_bump]` (`InvalidPda`); owned by SPL Token (`InvalidOwner`) |
| 5 | operator_token | no | yes | owned by SPL Token (`InvalidOwner`), mint == `config.usdc_mint` (`InvalidMint`). Receives `amount_owed`. |
| 6 | client_token | no | yes | owned by SPL Token (`InvalidOwner`), mint == `config.usdc_mint` (`InvalidMint`), token owner == `session.client` (`AccountMismatch`). Receives the refund. |
| 7 | client | no | yes | key == `session.client` (`AccountMismatch`). Receives the rent of escrow and session. |
| 8 | instructions_sysvar | no | no | key == Instructions sysvar id (`InvalidProgramId`) |
| 9 | token_program | no | no | key == SPL Token program id (`InvalidProgramId`) |

**GUESS:** `operator_token` may be any USDC account the operator chooses (the operator signs, so it is their choice); only its mint is checked. The client's refund account, by contrast, must belong to `session.client`, because the client does not sign settle.

**0-byte settle.** If `cumulative_bytes == 0`, skip the ed25519 introspection checks (steps 1 to 6 of "settle_session: ed25519 introspection checks"): the node is owed 0 and the client gets everything back, so no client signature is needed. Only the node operator can call it. This lets an operator clear a session whose client never signs (offline or hostile), which otherwise would keep `active_sessions > 0` forever and block `deregister_node`. **GUESS:** rent still goes to the client on this path (invariant: rent to client), so the operator pays only the tx fee for cleanup.

Effects, in order:
1. `owed = min(deposit, cumulative_bytes * price_per_mb / 1_000_000)` (u128 intermediate, floor).
2. `balance = TokenAccount::unpack(escrow).amount`; `refund = balance - owed` (checked, `MathOverflow`). Using the real balance refunds any dust sent to the escrow to the client.
3. If `owed > 0`: `transfer(escrow -> operator_token, owed)` signed by the session PDA.
4. If `refund > 0`: `transfer(escrow -> client_token, refund)` signed by the session PDA.
5. `close_account(escrow, destination = client, authority = session PDA)`.
6. `node.active_sessions -= 1` (checked, `MathOverflow`).
7. Close the session: move all lamports to client, `assign` to the System program, `resize(0)`.

## Receipt format

Message signed by the client (fixed 96 bytes, integers little endian):

```
domain   [u8; 16]  b"METERED_RCPT_V1\0"
program  Pubkey    program id (stops replay across deployments)
session  Pubkey    Session PDA
nonce    u64       Session.nonce (which opening of this PDA)
bytes    u64       cumulative bytes served
```
Total 16 + 32 + 32 + 8 + 8 = 96 bytes.

Settle closes the session, so a receipt works once per opening. The same Session PDA can be opened again later with the same `session_id`; `nonce` differs between openings, so an old receipt cannot settle the new session. The domain stays `METERED_RCPT_V1`: no 88-byte receipt was ever used outside tests.

## settle_session: ed25519 introspection checks

The transaction is `[Ed25519Program ix, settle_session ix]`. In `settle_session`:

1. Load the Instructions sysvar (check its address) and read the instruction at `current_index - 1`. Fixed position only: no search of earlier instructions. If `current_index == 0`, fail with `MissingEd25519Ix`.
2. Its `program_id` must equal the Ed25519 program id (`MissingEd25519Ix`).
3. `num_signatures == 1` and the data is long enough for one 14-byte offsets entry after the 2-byte header (`InvalidEd25519Ix`).
4. `signature_instruction_index`, `public_key_instruction_index`, `message_instruction_index` must all be `u16::MAX` (data lives in that same instruction). Reject anything else (`InvalidEd25519Ix`).
5. Read the pubkey at `public_key_offset` (bounds-checked, `InvalidEd25519Ix`): must equal `session.client` (`ReceiptSignerMismatch`).
6. Read the message at `message_data_offset`/`message_data_size` (bounds-checked, `InvalidEd25519Ix`): size must be 96 (`ReceiptMessageMismatch`) and bytes must equal the expected message built from `program_id`, session key, `session.nonce` and the `cumulative_bytes` argument.
7. Then do the math: `owed = min(deposit, cumulative_bytes * price_per_mb / 1_000_000)` with u128, floor.

Tests must cover: replay of a receipt from an earlier opening of the same session PDA, missing ed25519 ix, wrong program at that index, signer is not the client, message for another session, message for a different byte count, offsets pointing at another instruction, and owed > deposit (capped).

## Errors

`MeteredError` (u32 codes, numbered from 0 in the order listed): `InvalidAccountType, InvalidPda, InvalidOwner, InvalidMint, MissingSigner, StakeTooLow, NodeHasActiveSessions, MissingEd25519Ix, InvalidEd25519Ix, ReceiptSignerMismatch, ReceiptMessageMismatch, MathOverflow, AlreadyInitialized, InvalidArgument, InvalidProgramId, AccountMismatch, NodeDeregistered`.

`AccountMismatch` (15): an account is valid by itself but is not the one a stored field names (`operator != node.operator`, `node != session.node`, `client != session.client`, refund account not owned by `session.client`).

`NodeDeregistered` (16): the Node is a tombstone; `open_session` and a second `deregister_node` refuse it.

The instruction tag is the Borsh enum variant index, so tag + payload is one `borsh::to_vec(&MeteredInstruction)`.
