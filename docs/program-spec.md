# Metered program spec (program core phase)

Status: Dec 12 2026. Design guesses confirmed by the founder on Dec 12 (decimal MB, 0.01 USDC/MB demo price, USDC stake, 10% slash, per-node price, wallet key signs receipts, 88-byte receipt). Remaining **GUESS** markers still need confirming.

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
| _reserved | [u8; 64] | |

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
| _reserved | [u8; 32] | |

Escrow: SPL token account, PDA `["escrow", session]`, authority = session PDA.

## Instructions

Instruction data: 1-byte tag + Borsh payload.

| Tag | Name | Signers | Effect |
|---|---|---|---|
| 0 | `init_config { min_stake, slash_bps, challengers }` | admin, payer | Create Config. Once only. See below. |
| 1 | `register_node { stake_amount, price_per_mb }` | operator | Create Node + stake vault, transfer `stake_amount >= min_stake` from operator. |
| 2 | `open_session { session_id, deposit }` | client | Create Session + escrow, transfer `deposit` from client. Node must be registered. Increments `active_sessions`. |
| 3 | `settle_session { cumulative_bytes }` | node operator | Verify ed25519 receipt (below). Pay node, refund client, close escrow and session. Decrements `active_sessions`. |
| 4 | `deregister_node` | operator | Requires `active_sessions == 0`. Return stake, close vault and Node. |

Possible later: `close_expired_session` so a client can reclaim escrow if the node never settles **(GUESS: needed before Demo Day? not in this phase)**.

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
| 2 | node | no | yes | PDA `["node", operator]`; must not already exist (`AlreadyInitialized`) |
| 3 | stake_vault | no | yes | PDA `["stake_vault", node]`; must not already exist (`AlreadyInitialized`) |
| 4 | operator_token | no | yes | owned by SPL Token, mint == `config.usdc_mint` (`InvalidMint`) |
| 5 | usdc_mint | no | no | key == `config.usdc_mint` (`InvalidMint`) |
| 6 | token_program | no | no | key == SPL Token program id (`InvalidProgramId`) |
| 7 | system_program | no | no | key == System program id (`InvalidProgramId`) |

Data checks: `stake_amount >= config.min_stake` (`StakeTooLow`); `price_per_mb > 0` (`InvalidArgument`). **GUESS:** a zero price is rejected because a free node earns nothing on settle.

Effects, in order: create Node (program-owned, `Node::LEN` = 131 bytes); create the stake vault (owned by SPL Token, 165 bytes) and `initialize_account3(vault, usdc_mint, owner = node PDA)`; `transfer(operator_token -> vault, stake_amount)` signed by operator; write Node with `stake_amount`, `price_per_mb`, `active_sessions = 0`, `reputation = 0`, `slashed_total = 0`, both bumps.

### open_session accounts

| # | Account | Signer | Writable | Checks |
|---|---|---|---|---|
| 0 | client | yes | yes | pays rent for Session and escrow; authority of the source token account; stored as `Session.client` |
| 1 | config | no | no | owned by program, `account_type == 1`, key == PDA `["config", bump]` with stored bump |
| 2 | node | no | yes | owned by program (`InvalidOwner`), `account_type == 2` and `Node::LEN` (`InvalidAccountType`), key == PDA `["node", node.operator, node.bump]` with stored bump (`InvalidPda`) |
| 3 | session | no | yes | PDA `["session", client, node, session_id.to_le_bytes()]`; must not already exist (`AlreadyInitialized`) |
| 4 | escrow | no | yes | PDA `["escrow", session]`; must not already exist (`AlreadyInitialized`) |
| 5 | client_token | no | yes | owned by SPL Token, mint == `config.usdc_mint` (`InvalidMint`) |
| 6 | usdc_mint | no | no | key == `config.usdc_mint` (`InvalidMint`) |
| 7 | token_program | no | no | key == SPL Token program id (`InvalidProgramId`) |
| 8 | system_program | no | no | key == System program id (`InvalidProgramId`) |

Data checks: `deposit > 0` (`InvalidArgument`). **GUESS:** a zero deposit is rejected; it could never pay the node. `session_id` is any u64; uniqueness comes from the PDA. **GUESS:** no minimum deposit and no maximum session length in this phase. **GUESS:** the client may be the node operator itself (no check); harmless, the money only moves between their own accounts.

Effects, in order: create Session (program-owned, `Session::LEN` = 131 bytes); create the escrow (owned by SPL Token, 165 bytes) and `initialize_account3(escrow, usdc_mint, owner = session PDA)`; `transfer(client_token -> escrow, deposit)` signed by client; `node.active_sessions += 1` (checked, `MathOverflow`); write Session with `client`, `node`, `session_id`, `deposit`, `price_per_mb = node.price_per_mb`, `opened_at = Clock::unix_timestamp`, both bumps.

Settle and any later close must move the escrow's **actual** token balance (`TokenAccount::unpack(escrow).amount`), not `Session.deposit`, before `close_account`: anyone can send dust to the escrow, and a non-zero balance blocks the close. `Session.deposit` stays the cap for `amount_owed`; any extra dust is refunded to the client.

## Receipt format

Message signed by the client (fixed 88 bytes, integers little endian):

```
domain   [u8; 16]  b"METERED_RCPT_V1\0"
program  Pubkey    program id (stops replay across deployments)
session  Pubkey    Session PDA
bytes    u64       cumulative bytes served
```
Total 16 + 32 + 32 + 8 = 88 bytes.

Cumulative receipts make a nonce unnecessary: the session closes on settle, so a receipt can only be used once.

## settle_session: ed25519 introspection checks

The transaction is `[Ed25519Program ix, settle_session ix]`. In `settle_session`:

1. Load the Instructions sysvar (check its address) and read the instruction at `current_index - 1`. Fixed position only: no search of earlier instructions. If `current_index == 0`, fail with `MissingEd25519Ix`.
2. Its `program_id` must equal the Ed25519 program id.
3. `num_signatures == 1`.
4. `signature_instruction_index`, `public_key_instruction_index`, `message_instruction_index` must all be `u16::MAX` (data lives in that same instruction). Reject anything else.
5. Read the pubkey at `public_key_offset`: must equal `session.client`.
6. Read the message at `message_data_offset`/`message_data_size`: size must be 88 and bytes must equal the expected message built from `program_id`, session key and the `cumulative_bytes` argument.
7. Then do the math: `owed = min(deposit, cumulative_bytes * price_per_mb / 1_000_000)` with u128, floor.

Tests must cover: missing ed25519 ix, wrong program at that index, signer is not the client, message for another session, message for a different byte count, offsets pointing at another instruction, and owed > deposit (capped).

## Errors

`MeteredError` (u32 codes, numbered from 0 in the order listed): `InvalidAccountType, InvalidPda, InvalidOwner, InvalidMint, MissingSigner, StakeTooLow, NodeHasActiveSessions, MissingEd25519Ix, InvalidEd25519Ix, ReceiptSignerMismatch, ReceiptMessageMismatch, MathOverflow, AlreadyInitialized, InvalidArgument, InvalidProgramId`.

The instruction tag is the Borsh enum variant index, so tag + payload is one `borsh::to_vec(&MeteredInstruction)`.
