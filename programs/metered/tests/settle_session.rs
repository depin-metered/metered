#![allow(clippy::result_large_err)]

mod common;

use borsh::BorshDeserialize;
use common::*;
use litesvm::types::TransactionResult;
use litesvm_token::{CreateAccount, CreateMint, MintTo};
use metered::{
    ed25519::{receipt_message, RECEIPT_LEN},
    error::MeteredError,
    instruction::{config_address, escrow_address, settle_session, stake_vault_address},
    state::{Node, Session},
};
use solana_account::Account;
use solana_ed25519_program::{new_ed25519_instruction_with_signature, DATA_START};
use solana_instruction_error::InstructionError;
use solana_keypair::Keypair;
use solana_program::{instruction::Instruction, pubkey::Pubkey};
use solana_signer::Signer;
use solana_system_interface::instruction as system_instruction;

const PRICE_PER_MB: u64 = 10_000; // 0.01 USDC per MB (demo price)
const STAKE: u64 = 150_000_000; // 150 USDC
const CLIENT_FUNDED: u64 = 5_000_000; // 5 USDC
const DEPOSIT: u64 = 2_000_000; // 2 USDC
const SESSION_ID: u64 = 7;
const BYTES: u64 = 50_000_000; // 50 MB
const OWED: u64 = 500_000; // 50 MB * 0.01 USDC
const TOKEN_ACCOUNT_LEN: usize = 165;
// PrecompileError::InvalidSignature, raised by the Ed25519 precompile itself.
const PRECOMPILE_INVALID_SIGNATURE: u32 = 2;

struct Ctx {
    env: Env,
    operator: Keypair,
    operator_token: Pubkey,
    node: Pubkey,
    client: Keypair,
    client_token: Pubkey,
    session: Pubkey,
}

/// Config initialized, a node registered at PRICE_PER_MB (operator token
/// account left at 0 after staking), a client holding CLIENT_FUNDED and one
/// open session SESSION_ID with DEPOSIT in escrow.
fn setup_settle_env() -> Ctx {
    let mut env = setup();
    init_config(&mut env);
    let (operator, operator_token) = funded_operator(&mut env, STAKE);
    let node = register_node(&mut env, &operator, &operator_token, STAKE, PRICE_PER_MB);
    let (client, client_token) = funded_client(&mut env, CLIENT_FUNDED);
    let session = open_session(&mut env, &client, &client_token, &node, SESSION_ID, DEPOSIT);
    Ctx {
        env,
        operator,
        operator_token,
        node,
        client,
        client_token,
        session,
    }
}

fn settle_ix(ctx: &Ctx, cumulative_bytes: u64) -> Instruction {
    settle_session(
        &ctx.env.program_id,
        &ctx.operator.pubkey(),
        &ctx.node,
        &ctx.session,
        &ctx.operator_token,
        &ctx.client_token,
        &ctx.client.pubkey(),
        cumulative_bytes,
    )
}

/// Ed25519 instruction with `signer`'s signature over `message`, built by the
/// SDK helper (all offsets point into the same instruction).
fn signed_ix(signer: &Keypair, message: &[u8]) -> Instruction {
    let sig = signer.sign_message(message);
    let sig: [u8; 64] = sig.as_ref().try_into().unwrap();
    new_ed25519_instruction_with_signature(message, &sig, &signer.pubkey().to_bytes())
}

/// The stored nonce of the session at `session`.
fn nonce_of(ctx: &Ctx, session: &Pubkey) -> u64 {
    let acc = ctx.env.svm.get_account(session).unwrap();
    Session::try_from_slice(&acc.data).unwrap().nonce
}

/// The client's receipt for `cumulative_bytes` on `session` (its current
/// opening).
fn receipt_ix(ctx: &Ctx, session: &Pubkey, cumulative_bytes: u64) -> Instruction {
    let msg = receipt_message(
        &ctx.env.program_id,
        session,
        nonce_of(ctx, session),
        cumulative_bytes,
    );
    signed_ix(&ctx.client, &msg)
}

/// Hand-built Ed25519 instruction data: header, then one 14-byte entry per
/// item of `entries` (sig_offset, sig_ix, pubkey_offset, pubkey_ix,
/// msg_offset, msg_size, msg_ix), then `payload`.
fn raw_ed25519_ix(num_signatures: u8, entries: &[[u16; 7]], payload: &[u8]) -> Instruction {
    let mut data = vec![num_signatures, 0];
    for e in entries {
        for v in e {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    data.extend_from_slice(payload);
    Instruction {
        program_id: solana_sdk_ids::ed25519_program::id(),
        accounts: vec![],
        data,
    }
}

/// Send `ixs` paid and signed by the operator.
fn run(ctx: &mut Ctx, ixs: &[Instruction]) -> TransactionResult {
    let operator = ctx.operator.insecure_clone();
    send(&mut ctx.env.svm, ixs, &operator, &[])
}

/// Valid receipt for BYTES followed by `settle` (settle is instruction 1).
fn run_with_receipt(ctx: &mut Ctx, settle: Instruction) -> TransactionResult {
    let session = ctx.session;
    let r = receipt_ix(ctx, &session, BYTES);
    run(ctx, &[r, settle])
}

fn node_state(ctx: &Ctx) -> Node {
    Node::try_from_slice(&ctx.env.svm.get_account(&ctx.node).unwrap().data).unwrap()
}

fn escrow_key(ctx: &Ctx, session: &Pubkey) -> Pubkey {
    escrow_address(&ctx.env.program_id, session).0
}

fn lamports(ctx: &Ctx, key: &Pubkey) -> u64 {
    ctx.env.svm.get_account(key).map_or(0, |a| a.lamports)
}

/// Copy `real` to a new address owned by `owner`.
fn copy_account(env: &mut Env, real: &Pubkey, owner: Pubkey) -> Pubkey {
    let acc = env.svm.get_account(real).unwrap();
    let fake = Pubkey::new_unique();
    env.svm.set_account(fake, Account { owner, ..acc }).unwrap();
    fake
}

fn assert_closed(ctx: &Ctx, key: &Pubkey) {
    let acc = ctx.env.svm.get_account(key);
    assert!(
        acc.is_none_or(|a| a.lamports == 0 && a.data.is_empty()),
        "account {key} still open"
    );
}

/// Settled with `owed` to the node and everything else in the escrow
/// (`DEPOSIT + dust - owed`) back to the client; both accounts closed.
fn assert_settled(ctx: &Ctx, owed: u64, refund: u64) {
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), owed);
    assert_eq!(
        token_balance(&ctx.env, &ctx.client_token),
        CLIENT_FUNDED - DEPOSIT + refund
    );
    assert_closed(ctx, &ctx.session);
    assert_closed(ctx, &escrow_key(ctx, &ctx.session));
    assert_eq!(node_state(ctx).active_sessions, 0);
}

/// Nothing moved: session and escrow still open with DEPOSIT, node counter 1.
fn assert_untouched(ctx: &Ctx) {
    let acc = ctx.env.svm.get_account(&ctx.session).unwrap();
    assert_eq!(acc.owner, ctx.env.program_id);
    assert_eq!(acc.data.len(), Session::LEN);
    assert_eq!(
        token_balance(&ctx.env, &escrow_key(ctx, &ctx.session)),
        DEPOSIT
    );
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), 0);
    assert_eq!(
        token_balance(&ctx.env, &ctx.client_token),
        CLIENT_FUNDED - DEPOSIT
    );
    assert_eq!(node_state(ctx).active_sessions, 1);
}

/// A USDC-shaped token account for `owner` on a fresh mint.
fn token_account_other_mint(ctx: &mut Ctx, owner: &Pubkey) -> Pubkey {
    let admin = ctx.env.admin.insecure_clone();
    let other = CreateMint::new(&mut ctx.env.svm, &admin)
        .decimals(USDC_DECIMALS)
        .send()
        .unwrap();
    CreateAccount::new(&mut ctx.env.svm, &admin, &other)
        .owner(owner)
        .send()
        .unwrap()
}

// ---------------------------------------------------------------- happy paths

#[test]
fn happy_path_exit_test_numbers() {
    let mut ctx = setup_settle_env();
    let node_before = node_state(&ctx);
    assert_eq!(node_before.active_sessions, 1);
    let escrow = escrow_key(&ctx, &ctx.session);
    let session_rent = ctx.env.svm.minimum_balance_for_rent_exemption(Session::LEN);
    let escrow_rent = ctx
        .env
        .svm
        .minimum_balance_for_rent_exemption(TOKEN_ACCOUNT_LEN);
    assert_eq!(lamports(&ctx, &ctx.session), session_rent);
    assert_eq!(lamports(&ctx, &escrow), escrow_rent);
    let (vault, _) = stake_vault_address(&ctx.env.program_id, &ctx.node);
    let client_sol_before = lamports(&ctx, &ctx.client.pubkey());

    let settle = settle_ix(&ctx, BYTES);
    let meta = run_with_receipt(&mut ctx, settle).unwrap();
    println!("settle_session CU: {}", meta.compute_units_consumed);

    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), 500_000);
    assert_eq!(
        token_balance(&ctx.env, &ctx.client_token),
        CLIENT_FUNDED - DEPOSIT + 1_500_000
    );
    assert_settled(&ctx, OWED, DEPOSIT - OWED);
    assert_eq!(
        lamports(&ctx, &ctx.client.pubkey()) - client_sol_before,
        session_rent + escrow_rent
    );
    assert_eq!(
        node_state(&ctx),
        Node {
            active_sessions: 0,
            ..node_before
        }
    );
    assert_eq!(token_balance(&ctx.env, &vault), STAKE);
}

#[test]
fn rounds_owed_down() {
    let mut ctx = setup_settle_env();
    let bytes = 1_999_999; // 1_999_999 * 10_000 / 1_000_000 = 19_999.99
    let session = ctx.session;
    let r = receipt_ix(&ctx, &session, bytes);
    let s = settle_ix(&ctx, bytes);
    run(&mut ctx, &[r, s]).unwrap();
    assert_settled(&ctx, 19_999, DEPOSIT - 19_999);
}

#[test]
fn owed_above_deposit_is_capped() {
    let mut ctx = setup_settle_env();
    let bytes = 300_000_000; // 3 USDC owed, deposit is 2
    let session = ctx.session;
    let r = receipt_ix(&ctx, &session, bytes);
    let s = settle_ix(&ctx, bytes);
    run(&mut ctx, &[r, s]).unwrap();
    assert_settled(&ctx, DEPOSIT, 0);
}

#[test]
fn owed_beyond_u64_is_capped() {
    let mut ctx = setup_settle_env();
    // u64::MAX * 10_000 / 1e6 does not fit in u64.
    let bytes = u64::MAX;
    let session = ctx.session;
    let r = receipt_ix(&ctx, &session, bytes);
    let s = settle_ix(&ctx, bytes);
    run(&mut ctx, &[r, s]).unwrap();
    assert_settled(&ctx, DEPOSIT, 0);
}

#[test]
fn zero_byte_settle_needs_no_receipt() {
    let mut ctx = setup_settle_env();
    let session_rent = lamports(&ctx, &ctx.session);
    let escrow_rent = lamports(&ctx, &escrow_key(&ctx, &ctx.session));
    let client_sol_before = lamports(&ctx, &ctx.client.pubkey());
    let s = settle_ix(&ctx, 0);
    run(&mut ctx, &[s]).unwrap();
    assert_settled(&ctx, 0, DEPOSIT);
    assert_eq!(
        lamports(&ctx, &ctx.client.pubkey()) - client_sol_before,
        session_rent + escrow_rent
    );
}

#[test]
fn zero_byte_settle_clears_sessions_of_silent_clients() {
    // Stake-lock scenario: clients open sessions and never sign a receipt.
    // The operator can still clear every one of them.
    let mut ctx = setup_settle_env();
    let (other, other_token) = funded_client(&mut ctx.env, CLIENT_FUNDED);
    let node = ctx.node;
    let other_session = open_session(
        &mut ctx.env,
        &other,
        &other_token,
        &node,
        SESSION_ID,
        DEPOSIT,
    );
    assert_eq!(node_state(&ctx).active_sessions, 2);

    let s1 = settle_ix(&ctx, 0);
    let s2 = settle_session(
        &ctx.env.program_id,
        &ctx.operator.pubkey(),
        &node,
        &other_session,
        &ctx.operator_token,
        &other_token,
        &other.pubkey(),
        0,
    );
    run(&mut ctx, &[s1]).unwrap();
    run(&mut ctx, &[s2]).unwrap();

    assert_settled(&ctx, 0, DEPOSIT);
    assert_eq!(token_balance(&ctx.env, &other_token), CLIENT_FUNDED);
    assert_closed(&ctx, &other_session);
    assert_closed(&ctx, &escrow_key(&ctx, &other_session));
    assert_eq!(node_state(&ctx).active_sessions, 0);
}

#[test]
fn dust_in_escrow_is_refunded_to_client() {
    let mut ctx = setup_settle_env();
    let dust = 123;
    let escrow = escrow_key(&ctx, &ctx.session);
    let admin = ctx.env.admin.insecure_clone();
    let mint = ctx.env.usdc_mint;
    MintTo::new(&mut ctx.env.svm, &admin, &mint, &escrow, dust)
        .send()
        .unwrap();
    assert_eq!(token_balance(&ctx.env, &escrow), DEPOSIT + dust);
    let s = settle_ix(&ctx, BYTES);
    run_with_receipt(&mut ctx, s).unwrap();
    assert_settled(&ctx, OWED, DEPOSIT - OWED + dust);
}

// ------------------------------------------------------- ed25519 introspection

#[test]
fn fails_missing_ed25519_ix() {
    let mut ctx = setup_settle_env();
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(run(&mut ctx, &[s]), 0, MeteredError::MissingEd25519Ix);
    assert_untouched(&ctx);
}

#[test]
fn fails_previous_ix_is_other_program() {
    let mut ctx = setup_settle_env();
    let transfer =
        system_instruction::transfer(&ctx.operator.pubkey(), &Pubkey::new_unique(), 1_000_000);
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(
        run(&mut ctx, &[transfer, s]),
        1,
        MeteredError::MissingEd25519Ix,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_ed25519_ix_not_immediately_before() {
    let mut ctx = setup_settle_env();
    let session = ctx.session;
    let r = receipt_ix(&ctx, &session, BYTES);
    let transfer =
        system_instruction::transfer(&ctx.operator.pubkey(), &Pubkey::new_unique(), 1_000_000);
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(
        run(&mut ctx, &[r, transfer, s]),
        2,
        MeteredError::MissingEd25519Ix,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_signer_is_not_client() {
    let mut ctx = setup_settle_env();
    let msg = receipt_message(
        &ctx.env.program_id,
        &ctx.session,
        nonce_of(&ctx, &ctx.session),
        BYTES,
    );
    let r = signed_ix(&Keypair::new(), &msg);
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(
        run(&mut ctx, &[r, s]),
        1,
        MeteredError::ReceiptSignerMismatch,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_operator_signs_own_receipt() {
    let mut ctx = setup_settle_env();
    let msg = receipt_message(
        &ctx.env.program_id,
        &ctx.session,
        nonce_of(&ctx, &ctx.session),
        BYTES,
    );
    let operator = ctx.operator.insecure_clone();
    let r = signed_ix(&operator, &msg);
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(
        run(&mut ctx, &[r, s]),
        1,
        MeteredError::ReceiptSignerMismatch,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_replay_after_session_id_reused() {
    // Settle opening 0, reopen the same session PDA (same client, node and
    // session_id), then replay the old receipt: the nonce differs, so it
    // must not pay the node from the new deposit.
    let mut ctx = setup_settle_env();
    let session = ctx.session;
    let old_receipt = receipt_ix(&ctx, &session, BYTES);
    let s = settle_ix(&ctx, BYTES);
    run(&mut ctx, &[old_receipt.clone(), s]).unwrap();
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), OWED);

    let client = ctx.client.insecure_clone();
    let token = ctx.client_token;
    let node = ctx.node;
    let reopened = open_session(&mut ctx.env, &client, &token, &node, SESSION_ID, DEPOSIT);
    assert_eq!(reopened, session);
    assert_eq!(nonce_of(&ctx, &session), 1);

    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(
        run(&mut ctx, &[old_receipt, s]),
        1,
        MeteredError::ReceiptMessageMismatch,
    );
    // Nothing moved: the new deposit is still in escrow.
    assert_eq!(
        token_balance(&ctx.env, &escrow_key(&ctx, &session)),
        DEPOSIT
    );
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), OWED);
    assert_eq!(
        token_balance(&ctx.env, &ctx.client_token),
        CLIENT_FUNDED - OWED - DEPOSIT
    );
    assert_eq!(node_state(&ctx).active_sessions, 1);

    // A fresh receipt for the new opening settles normally.
    let fresh = receipt_ix(&ctx, &session, BYTES);
    let s = settle_ix(&ctx, BYTES);
    run(&mut ctx, &[fresh, s]).unwrap();
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), 2 * OWED);
    assert_eq!(
        token_balance(&ctx.env, &ctx.client_token),
        CLIENT_FUNDED - 2 * OWED
    );
    assert_eq!(node_state(&ctx).active_sessions, 0);
    assert_eq!(node_state(&ctx).sessions_opened, 2);
}

#[test]
fn fails_receipt_with_wrong_nonce() {
    let mut ctx = setup_settle_env();
    let nonce = nonce_of(&ctx, &ctx.session) + 1;
    let msg = receipt_message(&ctx.env.program_id, &ctx.session, nonce, BYTES);
    let client = ctx.client.insecure_clone();
    let r = signed_ix(&client, &msg);
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(
        run(&mut ctx, &[r, s]),
        1,
        MeteredError::ReceiptMessageMismatch,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_receipt_for_another_session() {
    let mut ctx = setup_settle_env();
    let client = ctx.client.insecure_clone();
    let token = ctx.client_token;
    let node = ctx.node;
    let other = open_session(&mut ctx.env, &client, &token, &node, SESSION_ID + 1, 1);
    let r = receipt_ix(&ctx, &other, BYTES);
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(
        run(&mut ctx, &[r, s]),
        1,
        MeteredError::ReceiptMessageMismatch,
    );
    assert_eq!(
        token_balance(&ctx.env, &escrow_key(&ctx, &ctx.session)),
        DEPOSIT
    );
    assert_eq!(node_state(&ctx).active_sessions, 2);
}

#[test]
fn fails_receipt_for_other_byte_count() {
    let mut ctx = setup_settle_env();
    let session = ctx.session;
    let r = receipt_ix(&ctx, &session, BYTES);
    let s = settle_ix(&ctx, BYTES + 1);
    assert_metered_err(
        run(&mut ctx, &[r, s]),
        1,
        MeteredError::ReceiptMessageMismatch,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_receipt_for_other_program_id() {
    let mut ctx = setup_settle_env();
    let msg = receipt_message(
        &Pubkey::new_unique(),
        &ctx.session,
        nonce_of(&ctx, &ctx.session),
        BYTES,
    );
    let client = ctx.client.insecure_clone();
    let r = signed_ix(&client, &msg);
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(
        run(&mut ctx, &[r, s]),
        1,
        MeteredError::ReceiptMessageMismatch,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_receipt_message_wrong_length() {
    let mut ctx = setup_settle_env();
    let msg = receipt_message(
        &ctx.env.program_id,
        &ctx.session,
        nonce_of(&ctx, &ctx.session),
        BYTES,
    );
    let client = ctx.client.insecure_clone();
    // A valid signature over all but the last byte.
    let r = signed_ix(&client, &msg[..RECEIPT_LEN - 1]);
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(
        run(&mut ctx, &[r, s]),
        1,
        MeteredError::ReceiptMessageMismatch,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_offsets_point_at_another_instruction() {
    // Instruction 0 is a genuine receipt. Instruction 1 is an Ed25519
    // instruction with no data of its own whose offsets all point into
    // instruction 0, so the precompile verifies it successfully. Settle must
    // still reject it because the data is not in the instruction it reads.
    let mut ctx = setup_settle_env();
    let session = ctx.session;
    let genuine = receipt_ix(&ctx, &session, BYTES);
    let pk = DATA_START as u16;
    let sig = pk + 32;
    let msg = sig + 64;
    let pointer = raw_ed25519_ix(1, &[[sig, 0, pk, 0, msg, RECEIPT_LEN as u16, 0]], &[]);
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(
        run(&mut ctx, &[genuine, pointer, s]),
        2,
        MeteredError::InvalidEd25519Ix,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_only_message_points_at_another_instruction() {
    // Pubkey and signature are in the same instruction; only the message
    // lives in instruction 0.
    let mut ctx = setup_settle_env();
    let session = ctx.session;
    let genuine = receipt_ix(&ctx, &session, BYTES);
    let src_msg = DATA_START as u16 + 32 + 64;
    let genuine_data = genuine.data.clone();
    let payload = &genuine_data[DATA_START..DATA_START + 96]; // pubkey | sig
    let pk = DATA_START as u16;
    let sig = pk + 32;
    let pointer = raw_ed25519_ix(
        1,
        &[[sig, u16::MAX, pk, u16::MAX, src_msg, RECEIPT_LEN as u16, 0]],
        payload,
    );
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(
        run(&mut ctx, &[genuine, pointer, s]),
        2,
        MeteredError::InvalidEd25519Ix,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_two_signatures() {
    let mut ctx = setup_settle_env();
    let session = ctx.session;
    let genuine = receipt_ix(&ctx, &session, BYTES);
    // pubkey | sig | msg, after a header with two entries.
    let payload = genuine.data[DATA_START..].to_vec();
    let pk = (2 + 2 * 14) as u16;
    let sig = pk + 32;
    let msg = sig + 64;
    let entry = [
        sig,
        u16::MAX,
        pk,
        u16::MAX,
        msg,
        RECEIPT_LEN as u16,
        u16::MAX,
    ];
    let r = raw_ed25519_ix(2, &[entry, entry], &payload);
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(run(&mut ctx, &[r, s]), 1, MeteredError::InvalidEd25519Ix);
    assert_untouched(&ctx);
}

#[test]
fn fails_zero_signatures_header_only() {
    // [0, 0] passes the precompile (nothing to verify) but is too short for
    // one offsets entry.
    let mut ctx = setup_settle_env();
    let r = raw_ed25519_ix(0, &[], &[]);
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(run(&mut ctx, &[r, s]), 1, MeteredError::InvalidEd25519Ix);
    assert_untouched(&ctx);
}

#[test]
fn fails_bad_signature_at_precompile() {
    // The real Ed25519 precompile rejects a forged signature itself, in
    // instruction 0, before settle runs.
    let mut ctx = setup_settle_env();
    let session = ctx.session;
    let mut r = receipt_ix(&ctx, &session, BYTES);
    r.data[DATA_START + 32] ^= 1; // flip a signature bit
    let s = settle_ix(&ctx, BYTES);
    assert_ix_err(
        run(&mut ctx, &[r, s]),
        0,
        InstructionError::Custom(PRECOMPILE_INVALID_SIGNATURE),
    );
    assert_untouched(&ctx);
}

// ------------------------------------------------------------- account checks

#[test]
fn fails_wrong_token_program() {
    let mut ctx = setup_settle_env();
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[9].pubkey = Pubkey::new_unique();
    assert_metered_err(
        run_with_receipt(&mut ctx, s),
        1,
        MeteredError::InvalidProgramId,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_wrong_instructions_sysvar() {
    let mut ctx = setup_settle_env();
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[8].pubkey = Pubkey::new_unique();
    assert_metered_err(
        run_with_receipt(&mut ctx, s),
        1,
        MeteredError::InvalidProgramId,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_config_not_owned_by_program() {
    let mut ctx = setup_settle_env();
    let (config, _) = config_address(&ctx.env.program_id);
    let fake = copy_account(&mut ctx.env, &config, Pubkey::new_unique());
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[1].pubkey = fake;
    assert_metered_err(run_with_receipt(&mut ctx, s), 1, MeteredError::InvalidOwner);
    assert_untouched(&ctx);
}

#[test]
fn fails_node_not_owned_by_program() {
    let mut ctx = setup_settle_env();
    let node = ctx.node;
    let fake = copy_account(&mut ctx.env, &node, Pubkey::new_unique());
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[2].pubkey = fake;
    assert_metered_err(run_with_receipt(&mut ctx, s), 1, MeteredError::InvalidOwner);
    assert_untouched(&ctx);
}

#[test]
fn fails_config_passed_as_node() {
    let mut ctx = setup_settle_env();
    let (config, _) = config_address(&ctx.env.program_id);
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[2].pubkey = config;
    assert_metered_err(
        run_with_receipt(&mut ctx, s),
        1,
        MeteredError::InvalidAccountType,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_node_copy_at_other_address() {
    let mut ctx = setup_settle_env();
    let node = ctx.node;
    let program_id = ctx.env.program_id;
    let fake = copy_account(&mut ctx.env, &node, program_id);
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[2].pubkey = fake;
    assert_metered_err(run_with_receipt(&mut ctx, s), 1, MeteredError::InvalidPda);
    assert_untouched(&ctx);
}

#[test]
fn fails_node_of_other_operator() {
    // A second registered operator tries to settle the first node's session
    // with its own (valid) node.
    let mut ctx = setup_settle_env();
    let (op2, op2_token) = funded_operator(&mut ctx.env, STAKE);
    let node2 = register_node(&mut ctx.env, &op2, &op2_token, STAKE, PRICE_PER_MB);
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[0].pubkey = op2.pubkey();
    s.accounts[2].pubkey = node2;
    s.accounts[5].pubkey = op2_token;
    let session = ctx.session;
    let r = receipt_ix(&ctx, &session, BYTES);
    assert_metered_err(
        send(&mut ctx.env.svm, &[r, s], &op2, &[]),
        1,
        MeteredError::AccountMismatch,
    );
    assert_untouched(&ctx);
    assert_eq!(token_balance(&ctx.env, &op2_token), 0);
}

#[test]
fn fails_session_not_owned_by_program() {
    let mut ctx = setup_settle_env();
    let session = ctx.session;
    let fake = copy_account(&mut ctx.env, &session, Pubkey::new_unique());
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[3].pubkey = fake;
    assert_metered_err(run_with_receipt(&mut ctx, s), 1, MeteredError::InvalidOwner);
    assert_untouched(&ctx);
}

#[test]
fn fails_node_passed_as_session() {
    let mut ctx = setup_settle_env();
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[3].pubkey = ctx.node;
    assert_metered_err(
        run_with_receipt(&mut ctx, s),
        1,
        MeteredError::InvalidAccountType,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_session_copy_at_other_address() {
    let mut ctx = setup_settle_env();
    let session = ctx.session;
    let program_id = ctx.env.program_id;
    let fake = copy_account(&mut ctx.env, &session, program_id);
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[3].pubkey = fake;
    assert_metered_err(run_with_receipt(&mut ctx, s), 1, MeteredError::InvalidPda);
    assert_untouched(&ctx);
}

#[test]
fn fails_wrong_escrow() {
    let mut ctx = setup_settle_env();
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[4].pubkey = Pubkey::new_unique();
    assert_metered_err(run_with_receipt(&mut ctx, s), 1, MeteredError::InvalidPda);
    assert_untouched(&ctx);
}

#[test]
fn fails_escrow_of_other_session() {
    let mut ctx = setup_settle_env();
    let client = ctx.client.insecure_clone();
    let token = ctx.client_token;
    let node = ctx.node;
    let other = open_session(
        &mut ctx.env,
        &client,
        &token,
        &node,
        SESSION_ID + 1,
        DEPOSIT,
    );
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[4].pubkey = escrow_key(&ctx, &other);
    assert_metered_err(run_with_receipt(&mut ctx, s), 1, MeteredError::InvalidPda);
    assert_eq!(token_balance(&ctx.env, &escrow_key(&ctx, &other)), DEPOSIT);
    assert_eq!(node_state(&ctx).active_sessions, 2);
}

#[test]
fn fails_escrow_not_owned_by_token_program() {
    let mut ctx = setup_settle_env();
    let escrow = escrow_key(&ctx, &ctx.session);
    let acc = ctx.env.svm.get_account(&escrow).unwrap();
    ctx.env
        .svm
        .set_account(
            escrow,
            Account {
                owner: Pubkey::new_unique(),
                ..acc
            },
        )
        .unwrap();
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(run_with_receipt(&mut ctx, s), 1, MeteredError::InvalidOwner);
    assert_eq!(node_state(&ctx).active_sessions, 1);
}

#[test]
fn fails_operator_token_not_owned_by_token_program() {
    let mut ctx = setup_settle_env();
    let token = ctx.operator_token;
    let fake = copy_account(&mut ctx.env, &token, Pubkey::new_unique());
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[5].pubkey = fake;
    assert_metered_err(run_with_receipt(&mut ctx, s), 1, MeteredError::InvalidOwner);
    assert_untouched(&ctx);
}

#[test]
fn fails_client_token_not_owned_by_token_program() {
    let mut ctx = setup_settle_env();
    let token = ctx.client_token;
    let fake = copy_account(&mut ctx.env, &token, Pubkey::new_unique());
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[6].pubkey = fake;
    assert_metered_err(run_with_receipt(&mut ctx, s), 1, MeteredError::InvalidOwner);
    assert_untouched(&ctx);
}

#[test]
fn fails_operator_not_signer() {
    let mut ctx = setup_settle_env();
    let payer = ctx.env.admin.insecure_clone();
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[0].is_signer = false;
    let session = ctx.session;
    let r = receipt_ix(&ctx, &session, BYTES);
    assert_metered_err(
        send(&mut ctx.env.svm, &[r, s], &payer, &[]),
        1,
        MeteredError::MissingSigner,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_signer_is_not_node_operator() {
    let mut ctx = setup_settle_env();
    let impostor = Keypair::new();
    ctx.env
        .svm
        .airdrop(&impostor.pubkey(), 1_000_000_000)
        .unwrap();
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[0].pubkey = impostor.pubkey();
    let session = ctx.session;
    let r = receipt_ix(&ctx, &session, BYTES);
    assert_metered_err(
        send(&mut ctx.env.svm, &[r, s], &impostor, &[]),
        1,
        MeteredError::AccountMismatch,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_client_is_not_session_client() {
    let mut ctx = setup_settle_env();
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[7].pubkey = Pubkey::new_unique();
    assert_metered_err(
        run_with_receipt(&mut ctx, s),
        1,
        MeteredError::AccountMismatch,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_client_token_owned_by_someone_else() {
    let mut ctx = setup_settle_env();
    let (_, someone_elses) = funded_client(&mut ctx.env, 0);
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[6].pubkey = someone_elses;
    assert_metered_err(
        run_with_receipt(&mut ctx, s),
        1,
        MeteredError::AccountMismatch,
    );
    assert_untouched(&ctx);
    assert_eq!(token_balance(&ctx.env, &someone_elses), 0);
}

#[test]
fn fails_operator_token_wrong_mint() {
    let mut ctx = setup_settle_env();
    let owner = ctx.operator.pubkey();
    let wrong = token_account_other_mint(&mut ctx, &owner);
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[5].pubkey = wrong;
    assert_metered_err(run_with_receipt(&mut ctx, s), 1, MeteredError::InvalidMint);
    assert_untouched(&ctx);
}

#[test]
fn fails_client_token_wrong_mint() {
    let mut ctx = setup_settle_env();
    let owner = ctx.client.pubkey();
    let wrong = token_account_other_mint(&mut ctx, &owner);
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[6].pubkey = wrong;
    assert_metered_err(run_with_receipt(&mut ctx, s), 1, MeteredError::InvalidMint);
    assert_untouched(&ctx);
}

fn assert_readonly_rejected(index: usize) {
    let mut ctx = setup_settle_env();
    let mut s = settle_ix(&ctx, BYTES);
    s.accounts[index].is_writable = false;
    assert_ix_err(
        run_with_receipt(&mut ctx, s),
        1,
        InstructionError::InvalidAccountData,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_node_not_writable() {
    assert_readonly_rejected(2);
}

#[test]
fn fails_session_not_writable() {
    assert_readonly_rejected(3);
}

#[test]
fn fails_escrow_not_writable() {
    assert_readonly_rejected(4);
}

#[test]
fn fails_operator_token_not_writable() {
    assert_readonly_rejected(5);
}

#[test]
fn fails_client_token_not_writable() {
    assert_readonly_rejected(6);
}

#[test]
fn fails_client_not_writable() {
    assert_readonly_rejected(7);
}

#[test]
fn fails_settling_twice() {
    let mut ctx = setup_settle_env();
    let session = ctx.session;
    let receipt = receipt_ix(&ctx, &session, BYTES);
    let s = settle_ix(&ctx, BYTES);
    run(&mut ctx, &[receipt.clone(), s]).unwrap();
    let again = settle_ix(&ctx, BYTES);
    // The closed session is a System-owned (or missing) account now.
    assert_metered_err(
        run(&mut ctx, &[receipt, again]),
        1,
        MeteredError::InvalidOwner,
    );
    assert_settled(&ctx, OWED, DEPOSIT - OWED);
}

#[test]
fn fails_active_sessions_underflow() {
    let mut ctx = setup_settle_env();
    let mut acc = ctx.env.svm.get_account(&ctx.node).unwrap();
    let mut state = Node::try_from_slice(&acc.data).unwrap();
    state.active_sessions = 0;
    acc.data = borsh::to_vec(&state).unwrap();
    let node = ctx.node;
    ctx.env.svm.set_account(node, acc).unwrap();
    let s = settle_ix(&ctx, BYTES);
    assert_metered_err(run_with_receipt(&mut ctx, s), 1, MeteredError::MathOverflow);
    // Whole transaction reverted, transfers included.
    assert_eq!(node_state(&ctx).active_sessions, 0);
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), 0);
    assert_eq!(
        token_balance(&ctx.env, &escrow_key(&ctx, &ctx.session)),
        DEPOSIT
    );
}

#[test]
fn fails_truncated_instruction_data() {
    let mut ctx = setup_settle_env();
    let mut s = settle_ix(&ctx, BYTES);
    assert_eq!(s.data.len(), 9);
    s.data.pop();
    assert_ix_err(
        run_with_receipt(&mut ctx, s),
        1,
        InstructionError::InvalidInstructionData,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_trailing_instruction_data() {
    let mut ctx = setup_settle_env();
    let mut s = settle_ix(&ctx, BYTES);
    s.data.push(0);
    assert_ix_err(
        run_with_receipt(&mut ctx, s),
        1,
        InstructionError::InvalidInstructionData,
    );
    assert_untouched(&ctx);
}
