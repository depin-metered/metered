#![allow(clippy::result_large_err)]

mod common;

use borsh::BorshDeserialize;
use common::*;
use litesvm::types::TransactionResult;
use litesvm_token::{CreateAccount, CreateMint, MintTo};
use metered::{
    ed25519::receipt_message,
    error::MeteredError,
    instruction::{
        config_address, deregister_node, escrow_address, node_address, open_session as open_ix,
        settle_session, stake_vault_address,
    },
    state::{Node, Session},
};
use solana_account::Account;
use solana_ed25519_program::new_ed25519_instruction_with_signature;
use solana_instruction_error::InstructionError;
use solana_keypair::Keypair;
use solana_program::{instruction::Instruction, pubkey::Pubkey};
use solana_signer::Signer;

const PRICE_PER_MB: u64 = 10_000; // 0.01 USDC per MB
const STAKE: u64 = 150_000_000; // 150 USDC
const CLIENT_FUNDED: u64 = 5_000_000; // 5 USDC
const DEPOSIT: u64 = 2_000_000; // 2 USDC
const BYTES: u64 = 50_000_000; // 50 MB
const OWED: u64 = 500_000; // 50 MB * 0.01 USDC
const TOKEN_ACCOUNT_LEN: usize = 165;
const SIGNATURE_FEE: u64 = 5_000;

struct Ctx {
    env: Env,
    operator: Keypair,
    operator_token: Pubkey,
    node: Pubkey,
    vault: Pubkey,
}

/// Config initialized and a node registered with STAKE; the operator's token
/// account is left at 0 after staking.
fn setup_dereg_env() -> Ctx {
    let mut env = setup();
    init_config(&mut env);
    let (operator, operator_token) = funded_operator(&mut env, STAKE);
    let node = register_node(&mut env, &operator, &operator_token, STAKE, PRICE_PER_MB);
    let vault = stake_vault_address(&env.program_id, &node).0;
    Ctx {
        env,
        operator,
        operator_token,
        node,
        vault,
    }
}

fn dereg_ix(ctx: &Ctx) -> Instruction {
    deregister_node(
        &ctx.env.program_id,
        &ctx.operator.pubkey(),
        &ctx.operator_token,
    )
}

/// Send `ixs` paid and signed by the operator.
fn run(ctx: &mut Ctx, ixs: &[Instruction]) -> TransactionResult {
    let operator = ctx.operator.insecure_clone();
    send(&mut ctx.env.svm, ixs, &operator, &[])
}

/// Send `ixs` paid by admin, with `signers` as extra signers.
fn run_admin(ctx: &mut Ctx, ixs: &[Instruction], signers: &[&Keypair]) -> TransactionResult {
    let admin = ctx.env.admin.insecure_clone();
    send(&mut ctx.env.svm, ixs, &admin, signers)
}

fn node_state(ctx: &Ctx) -> Node {
    Node::try_from_slice(&ctx.env.svm.get_account(&ctx.node).unwrap().data).unwrap()
}

fn set_node_state(ctx: &mut Ctx, state: &Node) {
    let mut acc = ctx.env.svm.get_account(&ctx.node).unwrap();
    acc.data = borsh::to_vec(state).unwrap();
    ctx.env.svm.set_account(ctx.node, acc).unwrap();
}

fn lamports(ctx: &Ctx, key: &Pubkey) -> u64 {
    ctx.env.svm.get_account(key).map_or(0, |a| a.lamports)
}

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

/// Nothing moved: vault holds STAKE, operator token 0, Node unchanged.
fn assert_untouched(ctx: &Ctx, node_before: &Node) {
    assert_eq!(token_balance(&ctx.env, &ctx.vault), STAKE);
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), 0);
    assert_eq!(&node_state(ctx), node_before);
}

fn other_mint_token_account(ctx: &mut Ctx, owner: &Pubkey) -> Pubkey {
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

fn mint_to(ctx: &mut Ctx, dest: &Pubkey, amount: u64) {
    let admin = ctx.env.admin.insecure_clone();
    let mint = ctx.env.usdc_mint;
    MintTo::new(&mut ctx.env.svm, &admin, &mint, dest, amount)
        .send()
        .unwrap();
}

/// 0-byte settle of `session` by the operator (no ed25519 ix needed).
fn settle_zero(ctx: &mut Ctx, session: &Pubkey, client: &Pubkey, client_token: &Pubkey) {
    let s = settle_session(
        &ctx.env.program_id,
        &ctx.operator.pubkey(),
        &ctx.node,
        session,
        &ctx.operator_token,
        client_token,
        client,
        0,
    );
    run(ctx, &[s]).unwrap();
}

fn nonce_of(ctx: &Ctx, session: &Pubkey) -> u64 {
    let acc = ctx.env.svm.get_account(session).unwrap();
    Session::try_from_slice(&acc.data).unwrap().nonce
}

fn signed_ix(signer: &Keypair, message: &[u8]) -> Instruction {
    let sig = signer.sign_message(message);
    let sig: [u8; 64] = sig.as_ref().try_into().unwrap();
    new_ed25519_instruction_with_signature(message, &sig, &signer.pubkey().to_bytes())
}

// ---------------------------------------------------------------- happy paths

#[test]
fn happy_path_deregisters_node() {
    let mut ctx = setup_dereg_env();
    let node_before = node_state(&ctx);
    let vault_rent = ctx
        .env
        .svm
        .minimum_balance_for_rent_exemption(TOKEN_ACCOUNT_LEN);
    let node_rent = ctx.env.svm.minimum_balance_for_rent_exemption(Node::LEN);
    assert_eq!(lamports(&ctx, &ctx.vault), vault_rent);
    let sol_before = lamports(&ctx, &ctx.operator.pubkey());

    let i = dereg_ix(&ctx);
    let meta = run(&mut ctx, &[i]).unwrap();
    println!("deregister_node CU: {}", meta.compute_units_consumed);

    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), STAKE);
    assert_closed(&ctx, &ctx.vault);
    assert_eq!(
        lamports(&ctx, &ctx.operator.pubkey()),
        sol_before + vault_rent - SIGNATURE_FEE
    );

    let acc = ctx.env.svm.get_account(&ctx.node).unwrap();
    assert_eq!(acc.owner, ctx.env.program_id);
    assert_eq!(acc.data.len(), Node::LEN);
    assert_eq!(acc.lamports, node_rent);
    assert_eq!(
        node_state(&ctx),
        Node {
            stake_amount: 0,
            deregistered: true,
            ..node_before
        }
    );
}

#[test]
fn dust_in_vault_goes_to_operator() {
    let mut ctx = setup_dereg_env();
    let dust = 1_234;
    let vault = ctx.vault;
    mint_to(&mut ctx, &vault, dust);
    assert_eq!(token_balance(&ctx.env, &ctx.vault), STAKE + dust);
    let i = dereg_ix(&ctx);
    run(&mut ctx, &[i]).unwrap();
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), STAKE + dust);
    assert_closed(&ctx, &ctx.vault);
    let n = node_state(&ctx);
    assert_eq!(n.stake_amount, 0);
    assert!(n.deregistered);
}

#[test]
fn active_session_blocks_until_settled() {
    let mut ctx = setup_dereg_env();
    let (client, client_token) = funded_client(&mut ctx.env, CLIENT_FUNDED);
    let node = ctx.node;
    let session = open_session(&mut ctx.env, &client, &client_token, &node, 1, DEPOSIT);
    let node_before = node_state(&ctx);
    assert_eq!(node_before.active_sessions, 1);

    let i = dereg_ix(&ctx);
    assert_metered_err(run(&mut ctx, &[i]), 0, MeteredError::NodeHasActiveSessions);
    assert_untouched(&ctx, &node_before);

    settle_zero(&mut ctx, &session, &client.pubkey(), &client_token);
    assert_eq!(node_state(&ctx).active_sessions, 0);
    assert_eq!(token_balance(&ctx.env, &client_token), CLIENT_FUNDED);

    let i = dereg_ix(&ctx);
    run(&mut ctx, &[i]).unwrap();
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), STAKE);
    assert_closed(&ctx, &ctx.vault);
    let n = node_state(&ctx);
    assert!(n.deregistered);
    assert_eq!(n.sessions_opened, 1);
}

#[test]
fn fails_deregister_twice() {
    let mut ctx = setup_dereg_env();
    let i = dereg_ix(&ctx);
    run(&mut ctx, &[i]).unwrap();
    let node_before = node_state(&ctx);
    let sol_before = lamports(&ctx, &ctx.operator.pubkey());

    // The tombstone check runs right after load_node, before the (closed)
    // vault is looked at.
    let i = dereg_ix(&ctx);
    assert_metered_err(run(&mut ctx, &[i]), 0, MeteredError::NodeDeregistered);
    assert_eq!(node_state(&ctx), node_before);
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), STAKE);
    assert_closed(&ctx, &ctx.vault);
    assert_eq!(
        lamports(&ctx, &ctx.operator.pubkey()),
        sol_before - SIGNATURE_FEE
    );
}

#[test]
fn deregister_and_reregister_in_one_transaction() {
    // Observed: this succeeds. close_account inside deregister leaves the
    // vault address empty and system-owned, so register_node in the next
    // instruction recreates it. Net effect: the stake round-trips through
    // the operator's token account, the vault rent is refunded then paid
    // again (net 0), and the Node keeps its history with the new price.
    let mut ctx = setup_dereg_env();
    let before = node_state(&ctx);
    let vault_rent = ctx
        .env
        .svm
        .minimum_balance_for_rent_exemption(TOKEN_ACCOUNT_LEN);
    let sol_before = lamports(&ctx, &ctx.operator.pubkey());
    let new_price = 20_000;
    let d = dereg_ix(&ctx);
    let r = metered::instruction::register_node(
        &ctx.env.program_id,
        &ctx.operator.pubkey(),
        &ctx.operator_token,
        &ctx.env.usdc_mint,
        STAKE,
        new_price,
    );
    run(&mut ctx, &[d, r]).unwrap();

    assert_eq!(
        node_state(&ctx),
        Node {
            price_per_mb: new_price,
            ..before
        }
    );
    let acc = ctx.env.svm.get_account(&ctx.vault).unwrap();
    assert_eq!(acc.owner, litesvm_token::TOKEN_ID);
    assert_eq!(acc.lamports, vault_rent);
    let v = token_account(&ctx.env, &ctx.vault);
    assert_eq!(v.amount, STAKE);
    assert_eq!(v.owner, ctx.node);
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), 0);
    assert_eq!(
        lamports(&ctx, &ctx.operator.pubkey()),
        sol_before - SIGNATURE_FEE
    );
}

/// Deregister, have a third party send `prefund` lamports to the closed
/// vault address, then re-register: it succeeds and the operator only tops
/// the vault up to rent exemption.
fn reregister_with_prefunded_vault(prefund_of_rent: impl Fn(u64) -> u64) {
    let mut ctx = setup_dereg_env();
    let i = dereg_ix(&ctx);
    run(&mut ctx, &[i]).unwrap();
    assert_closed(&ctx, &ctx.vault);
    let vault_rent = ctx
        .env
        .svm
        .minimum_balance_for_rent_exemption(TOKEN_ACCOUNT_LEN);
    let prefund = prefund_of_rent(vault_rent);
    let vault = ctx.vault;
    ctx.env.svm.airdrop(&vault, prefund).unwrap();
    assert_eq!(lamports(&ctx, &ctx.vault), prefund);

    let sol_before = lamports(&ctx, &ctx.operator.pubkey());
    let r = metered::instruction::register_node(
        &ctx.env.program_id,
        &ctx.operator.pubkey(),
        &ctx.operator_token,
        &ctx.env.usdc_mint,
        STAKE,
        PRICE_PER_MB,
    );
    run(&mut ctx, &[r]).unwrap();

    let acc = ctx.env.svm.get_account(&ctx.vault).unwrap();
    assert_eq!(acc.owner, litesvm_token::TOKEN_ID);
    assert_eq!(acc.data.len(), TOKEN_ACCOUNT_LEN);
    assert_eq!(acc.lamports, prefund.max(vault_rent));
    let v = token_account(&ctx.env, &ctx.vault);
    assert_eq!(v.amount, STAKE);
    assert_eq!(v.owner, ctx.node);
    assert_eq!(v.mint, ctx.env.usdc_mint);
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), 0);
    assert_eq!(
        lamports(&ctx, &ctx.operator.pubkey()),
        sol_before - vault_rent.saturating_sub(prefund) - SIGNATURE_FEE
    );
    let n = node_state(&ctx);
    assert!(!n.deregistered);
    assert_eq!(n.stake_amount, STAKE);
}

#[test]
fn reregister_with_vault_address_prefunded_below_rent() {
    reregister_with_prefunded_vault(|rent| rent / 2);
}

#[test]
fn reregister_with_vault_address_prefunded_above_rent() {
    reregister_with_prefunded_vault(|rent| rent + 1_000);
}

#[test]
fn open_session_on_tombstone_fails() {
    let mut ctx = setup_dereg_env();
    let i = dereg_ix(&ctx);
    run(&mut ctx, &[i]).unwrap();
    let node_before = node_state(&ctx);
    let (client, client_token) = funded_client(&mut ctx.env, CLIENT_FUNDED);
    let sol_before = lamports(&ctx, &client.pubkey());

    let o = open_ix(
        &ctx.env.program_id,
        &client.pubkey(),
        &ctx.node,
        &client_token,
        &ctx.env.usdc_mint,
        1,
        DEPOSIT,
    );
    assert_metered_err(
        send(&mut ctx.env.svm, &[o], &client, &[]),
        0,
        MeteredError::NodeDeregistered,
    );
    let (session, _) =
        metered::instruction::session_address(&ctx.env.program_id, &client.pubkey(), &ctx.node, 1);
    let (escrow, _) = escrow_address(&ctx.env.program_id, &session);
    assert_closed(&ctx, &session);
    assert_closed(&ctx, &escrow);
    assert_eq!(token_balance(&ctx.env, &client_token), CLIENT_FUNDED);
    assert_eq!(lamports(&ctx, &client.pubkey()), sol_before - SIGNATURE_FEE);
    assert_eq!(node_state(&ctx), node_before);
}

#[test]
fn reregister_after_deregister_keeps_history() {
    let mut ctx = setup_dereg_env();
    // One session opened and cleared, so sessions_opened is 1.
    let (client, client_token) = funded_client(&mut ctx.env, CLIENT_FUNDED);
    let node = ctx.node;
    let session = open_session(&mut ctx.env, &client, &client_token, &node, 1, DEPOSIT);
    settle_zero(&mut ctx, &session, &client.pubkey(), &client_token);
    // Nonzero history to prove it survives.
    let mut s = node_state(&ctx);
    s.reputation = 77;
    s.slashed_total = 12_345;
    set_node_state(&mut ctx, &s);

    let i = dereg_ix(&ctx);
    run(&mut ctx, &[i]).unwrap();
    let tomb = node_state(&ctx);
    assert!(tomb.deregistered);
    assert_eq!(tomb.sessions_opened, 1);

    let new_stake = STAKE + 10_000_000;
    let new_price = 20_000;
    let token = ctx.operator_token;
    mint_to(&mut ctx, &token, new_stake - STAKE); // now holds new_stake
    let node_rent = ctx.env.svm.minimum_balance_for_rent_exemption(Node::LEN);
    let vault_rent = ctx
        .env
        .svm
        .minimum_balance_for_rent_exemption(TOKEN_ACCOUNT_LEN);
    let sol_before = lamports(&ctx, &ctx.operator.pubkey());

    let r = metered::instruction::register_node(
        &ctx.env.program_id,
        &ctx.operator.pubkey(),
        &ctx.operator_token,
        &ctx.env.usdc_mint,
        new_stake,
        new_price,
    );
    run(&mut ctx, &[r]).unwrap();

    assert_eq!(
        node_state(&ctx),
        Node {
            stake_amount: new_stake,
            price_per_mb: new_price,
            active_sessions: 0,
            deregistered: false,
            ..tomb
        }
    );
    let n = node_state(&ctx);
    assert_eq!(n.reputation, 77);
    assert_eq!(n.slashed_total, 12_345);
    assert_eq!(n.sessions_opened, 1);
    let acc = ctx.env.svm.get_account(&ctx.node).unwrap();
    assert_eq!(acc.owner, ctx.env.program_id);
    assert_eq!(acc.data.len(), Node::LEN);
    assert_eq!(acc.lamports, node_rent);

    let v = token_account(&ctx.env, &ctx.vault);
    assert_eq!(v.amount, new_stake);
    assert_eq!(v.owner, ctx.node);
    assert_eq!(v.mint, ctx.env.usdc_mint);
    assert_eq!(lamports(&ctx, &ctx.vault), vault_rent);
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), 0);
    // Only the vault rent and one fee; no Node rent the second time.
    assert_eq!(
        lamports(&ctx, &ctx.operator.pubkey()),
        sol_before - vault_rent - SIGNATURE_FEE
    );
}

#[test]
fn fails_replay_across_reregistration() {
    const S: u64 = 7;
    let mut ctx = setup_dereg_env();
    let (client, client_token) = funded_client(&mut ctx.env, CLIENT_FUNDED);
    let node = ctx.node;
    let cpk = client.pubkey();

    // Session 1 (nonce 0), cleared; then session S gets nonce k = 1.
    let s1 = open_session(&mut ctx.env, &client, &client_token, &node, 1, DEPOSIT);
    settle_zero(&mut ctx, &s1, &cpk, &client_token);
    let session = open_session(&mut ctx.env, &client, &client_token, &node, S, DEPOSIT);
    let k = nonce_of(&ctx, &session);
    assert_eq!(k, 1);

    let msg = receipt_message(&ctx.env.program_id, &session, k, BYTES);
    let old_receipt = signed_ix(&client, &msg);
    let settle = |ctx: &Ctx| {
        settle_session(
            &ctx.env.program_id,
            &ctx.operator.pubkey(),
            &ctx.node,
            &session,
            &ctx.operator_token,
            &client_token,
            &cpk,
            BYTES,
        )
    };
    let s = settle(&ctx);
    run(&mut ctx, &[old_receipt.clone(), s]).unwrap();
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), OWED);

    // Deregister (operator gets STAKE + OWED in the same account) and
    // re-register with the same stake.
    let i = dereg_ix(&ctx);
    run(&mut ctx, &[i]).unwrap();
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), STAKE + OWED);
    let operator = ctx.operator.insecure_clone();
    let token = ctx.operator_token;
    register_node(&mut ctx.env, &operator, &token, STAKE, PRICE_PER_MB);
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), OWED);

    // One session first: with a reset counter it would take nonce 0, and
    // reopening S would then get nonce 1 == k.
    let s2 = open_session(&mut ctx.env, &client, &client_token, &node, 2, DEPOSIT);
    assert_eq!(nonce_of(&ctx, &s2), 2);
    let reopened = open_session(&mut ctx.env, &client, &client_token, &node, S, DEPOSIT);
    assert_eq!(reopened, session);
    assert_eq!(nonce_of(&ctx, &session), 3); // > k

    let client_before = token_balance(&ctx.env, &client_token);
    // s2 and S are open.
    assert_eq!(client_before, CLIENT_FUNDED - OWED - 2 * DEPOSIT);
    let escrow = escrow_address(&ctx.env.program_id, &session).0;
    let s = settle(&ctx);
    assert_metered_err(
        run(&mut ctx, &[old_receipt, s]),
        1,
        MeteredError::ReceiptMessageMismatch,
    );
    assert_eq!(token_balance(&ctx.env, &escrow), DEPOSIT);
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), OWED);
    assert_eq!(token_balance(&ctx.env, &client_token), client_before);
    assert_eq!(node_state(&ctx).active_sessions, 2);
}

#[test]
fn fails_register_live_node() {
    let mut ctx = setup_dereg_env();
    let node_before = node_state(&ctx);
    let token = ctx.operator_token;
    mint_to(&mut ctx, &token, STAKE);
    let r = metered::instruction::register_node(
        &ctx.env.program_id,
        &ctx.operator.pubkey(),
        &ctx.operator_token,
        &ctx.env.usdc_mint,
        STAKE,
        PRICE_PER_MB,
    );
    assert_metered_err(run(&mut ctx, &[r]), 0, MeteredError::AlreadyInitialized);
    assert_eq!(node_state(&ctx), node_before);
    assert_eq!(token_balance(&ctx.env, &ctx.vault), STAKE);
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), STAKE);
}

// ---------------------------------------------------------- account failures

/// Run a modified deregister ix paid by the operator and assert `err`.
fn expect_err(ctx: &mut Ctx, i: Instruction, err: MeteredError) {
    let before = node_state(ctx);
    assert_metered_err(run(ctx, &[i]), 0, err);
    assert_untouched(ctx, &before);
}

#[test]
fn fails_wrong_token_program() {
    let mut ctx = setup_dereg_env();
    let mut i = dereg_ix(&ctx);
    i.accounts[5].pubkey = Pubkey::new_unique();
    expect_err(&mut ctx, i, MeteredError::InvalidProgramId);
}

#[test]
fn fails_config_not_owned_by_program() {
    let mut ctx = setup_dereg_env();
    let config = config_address(&ctx.env.program_id).0;
    let fake = copy_account(&mut ctx.env, &config, Pubkey::new_unique());
    let mut i = dereg_ix(&ctx);
    i.accounts[1].pubkey = fake;
    expect_err(&mut ctx, i, MeteredError::InvalidOwner);
}

#[test]
fn fails_node_not_owned_by_program() {
    let mut ctx = setup_dereg_env();
    let node = ctx.node;
    let fake = copy_account(&mut ctx.env, &node, Pubkey::new_unique());
    let mut i = dereg_ix(&ctx);
    i.accounts[2].pubkey = fake;
    expect_err(&mut ctx, i, MeteredError::InvalidOwner);
}

#[test]
fn fails_config_passed_as_node() {
    let mut ctx = setup_dereg_env();
    let mut i = dereg_ix(&ctx);
    i.accounts[2].pubkey = config_address(&ctx.env.program_id).0;
    i.accounts[2].is_writable = true;
    expect_err(&mut ctx, i, MeteredError::InvalidAccountType);
}

#[test]
fn fails_node_copy_at_other_address() {
    let mut ctx = setup_dereg_env();
    let node = ctx.node;
    let program_id = ctx.env.program_id;
    let fake = copy_account(&mut ctx.env, &node, program_id);
    let mut i = dereg_ix(&ctx);
    i.accounts[2].pubkey = fake;
    expect_err(&mut ctx, i, MeteredError::InvalidPda);
}

#[test]
fn fails_wrong_stake_vault() {
    let mut ctx = setup_dereg_env();
    let mut i = dereg_ix(&ctx);
    // A real token account, but not the vault PDA.
    let other = token_account_of(&mut ctx);
    i.accounts[3].pubkey = other;
    expect_err(&mut ctx, i, MeteredError::InvalidPda);
}

#[test]
fn fails_vault_of_another_node() {
    let mut ctx = setup_dereg_env();
    let (op2, tok2) = funded_operator(&mut ctx.env, STAKE);
    let node2 = register_node(&mut ctx.env, &op2, &tok2, STAKE, PRICE_PER_MB);
    let vault2 = stake_vault_address(&ctx.env.program_id, &node2).0;
    let mut i = dereg_ix(&ctx);
    i.accounts[3].pubkey = vault2;
    expect_err(&mut ctx, i, MeteredError::InvalidPda);
    assert_eq!(token_balance(&ctx.env, &vault2), STAKE);
}

/// A USDC token account owned by the operator, holding 0.
fn token_account_of(ctx: &mut Ctx) -> Pubkey {
    let admin = ctx.env.admin.insecure_clone();
    let mint = ctx.env.usdc_mint;
    let owner = ctx.operator.pubkey();
    CreateAccount::new(&mut ctx.env.svm, &admin, &mint)
        .owner(&owner)
        .send()
        .unwrap()
}

#[test]
fn fails_vault_not_owned_by_token_program() {
    let mut ctx = setup_dereg_env();
    let node_before = node_state(&ctx);
    let real = ctx.env.svm.get_account(&ctx.vault).unwrap();
    ctx.env
        .svm
        .set_account(
            ctx.vault,
            Account {
                owner: solana_system_interface::program::id(),
                ..real.clone()
            },
        )
        .unwrap();
    let i = dereg_ix(&ctx);
    assert_metered_err(run(&mut ctx, &[i]), 0, MeteredError::InvalidOwner);
    assert_eq!(ctx.env.svm.get_account(&ctx.vault).unwrap().data, real.data);
    assert_eq!(token_balance(&ctx.env, &ctx.operator_token), 0);
    assert_eq!(node_state(&ctx), node_before);
}

#[test]
fn fails_operator_token_not_owned_by_token_program() {
    let mut ctx = setup_dereg_env();
    let token = ctx.operator_token;
    let fake = copy_account(&mut ctx.env, &token, Pubkey::new_unique());
    let mut i = dereg_ix(&ctx);
    i.accounts[4].pubkey = fake;
    expect_err(&mut ctx, i, MeteredError::InvalidOwner);
}

#[test]
fn fails_operator_token_wrong_mint() {
    let mut ctx = setup_dereg_env();
    let owner = ctx.operator.pubkey();
    let other = other_mint_token_account(&mut ctx, &owner);
    let mut i = dereg_ix(&ctx);
    i.accounts[4].pubkey = other;
    expect_err(&mut ctx, i, MeteredError::InvalidMint);
    assert_eq!(token_balance(&ctx.env, &other), 0);
}

#[test]
fn fails_operator_token_is_a_mint() {
    let mut ctx = setup_dereg_env();
    let mut i = dereg_ix(&ctx);
    i.accounts[4].pubkey = ctx.env.usdc_mint;
    expect_err(&mut ctx, i, MeteredError::InvalidMint);
}

#[test]
fn fails_operator_not_signer() {
    let mut ctx = setup_dereg_env();
    let mut i = dereg_ix(&ctx);
    i.accounts[0].is_signer = false;
    let before = node_state(&ctx);
    assert_metered_err(
        run_admin(&mut ctx, &[i], &[]),
        0,
        MeteredError::MissingSigner,
    );
    assert_untouched(&ctx, &before);
}

#[test]
fn fails_other_operator_signs_for_node() {
    let mut ctx = setup_dereg_env();
    let (impostor, impostor_token) = funded_operator(&mut ctx.env, 0);
    // This node's config/node/vault, the impostor's signer and token account.
    let mut i = dereg_ix(&ctx);
    i.accounts[0].pubkey = impostor.pubkey();
    i.accounts[4].pubkey = impostor_token;
    let before = node_state(&ctx);
    assert_metered_err(
        send(&mut ctx.env.svm, &[i], &impostor, &[]),
        0,
        MeteredError::AccountMismatch,
    );
    assert_untouched(&ctx, &before);
    assert_eq!(token_balance(&ctx.env, &impostor_token), 0);
}

#[test]
fn fails_operator_not_writable() {
    let mut ctx = setup_dereg_env();
    let mut i = dereg_ix(&ctx);
    i.accounts[0].is_writable = false;
    let operator = ctx.operator.insecure_clone();
    let before = node_state(&ctx);
    // Admin pays so the operator is not promoted to writable as fee payer.
    assert_ix_err(
        run_admin(&mut ctx, &[i], &[&operator]),
        0,
        InstructionError::InvalidAccountData,
    );
    assert_untouched(&ctx, &before);
}

fn assert_not_writable_fails(idx: usize) {
    let mut ctx = setup_dereg_env();
    let mut i = dereg_ix(&ctx);
    i.accounts[idx].is_writable = false;
    let before = node_state(&ctx);
    assert_ix_err(run(&mut ctx, &[i]), 0, InstructionError::InvalidAccountData);
    assert_untouched(&ctx, &before);
}

#[test]
fn fails_node_not_writable() {
    assert_not_writable_fails(2);
}

#[test]
fn fails_vault_not_writable() {
    assert_not_writable_fails(3);
}

#[test]
fn fails_operator_token_not_writable() {
    assert_not_writable_fails(4);
}

#[test]
fn fails_trailing_instruction_data() {
    let mut ctx = setup_dereg_env();
    let mut i = dereg_ix(&ctx);
    assert_eq!(i.data, vec![4]);
    i.data.push(0);
    let before = node_state(&ctx);
    assert_ix_err(
        run(&mut ctx, &[i]),
        0,
        InstructionError::InvalidInstructionData,
    );
    assert_untouched(&ctx, &before);
}

#[test]
fn node_address_matches_builder() {
    // Sanity: the builder targets the operator's Node PDA and its vault.
    let ctx = setup_dereg_env();
    let i = dereg_ix(&ctx);
    assert_eq!(
        i.accounts[2].pubkey,
        node_address(&ctx.env.program_id, &ctx.operator.pubkey()).0
    );
    assert_eq!(i.accounts[3].pubkey, ctx.vault);
}
