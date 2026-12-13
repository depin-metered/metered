#![allow(clippy::result_large_err)]

mod common;

use borsh::BorshDeserialize;
use common::*;
use litesvm::types::TransactionResult;
use litesvm_token::{spl_token::state::AccountState, CreateAccount, CreateMint, MintTo};
use metered::{
    error::MeteredError,
    instruction::{config_address, escrow_address, node_address, open_session, session_address},
    state::{Node, Session, ACCOUNT_TYPE_SESSION},
};
use solana_account::Account;
use solana_instruction_error::InstructionError;
use solana_keypair::Keypair;
use solana_program::{clock::Clock, instruction::Instruction, pubkey::Pubkey};
use solana_signer::Signer;

const PRICE_PER_MB: u64 = 1_000; // 0.001 USDC per MB
const STAKE: u64 = 150_000_000; // 150 USDC
const CLIENT_FUNDED: u64 = 5_000_000; // 5 USDC
const DEPOSIT: u64 = 2_000_000; // 2 USDC
const SESSION_ID: u64 = 7;
const NOW: i64 = 1_797_000_000; // arbitrary non-default clock
const TOKEN_ACCOUNT_LEN: usize = 165;
const SIGNATURE_FEE: u64 = 5_000;

// SPL Token error codes surfaced through CPI.
const TOKEN_INSUFFICIENT_FUNDS: u32 = 1;
const TOKEN_OWNER_MISMATCH: u32 = 4;

struct Ctx {
    env: Env,
    node: Pubkey,
    client: Keypair,
    client_token: Pubkey,
}

/// Config initialized, a node registered at PRICE_PER_MB, a client holding
/// CLIENT_FUNDED micro-USDC, and the clock set to NOW.
fn setup_session_env() -> Ctx {
    let mut env = setup();
    init_config(&mut env);
    let (operator, op_token) = funded_operator(&mut env, STAKE);
    let node = register_node(&mut env, &operator, &op_token, STAKE, PRICE_PER_MB);
    let (client, client_token) = funded_client(&mut env, CLIENT_FUNDED);
    let mut clock = env.svm.get_sysvar::<Clock>();
    clock.unix_timestamp = NOW;
    env.svm.set_sysvar(&clock);
    Ctx {
        env,
        node,
        client,
        client_token,
    }
}

fn ix_with(
    ctx: &Ctx,
    client: &Keypair,
    client_token: &Pubkey,
    id: u64,
    deposit: u64,
) -> Instruction {
    open_session(
        &ctx.env.program_id,
        &client.pubkey(),
        &ctx.node,
        client_token,
        &ctx.env.usdc_mint,
        id,
        deposit,
    )
}

fn ix(ctx: &Ctx) -> Instruction {
    ix_with(ctx, &ctx.client, &ctx.client_token, SESSION_ID, DEPOSIT)
}

fn run(ctx: &mut Ctx, ix: Instruction) -> TransactionResult {
    let client = ctx.client.insecure_clone();
    send(&mut ctx.env.svm, &[ix], &client, &[])
}

fn session_key(ctx: &Ctx, client: &Pubkey, id: u64) -> Pubkey {
    session_address(&ctx.env.program_id, client, &ctx.node, id).0
}

fn escrow_key(ctx: &Ctx, session: &Pubkey) -> Pubkey {
    escrow_address(&ctx.env.program_id, session).0
}

fn node_state(ctx: &Ctx) -> Node {
    Node::try_from_slice(&ctx.env.svm.get_account(&ctx.node).unwrap().data).unwrap()
}

/// Copy `real` to a new address owned by `owner`.
fn copy_account(env: &mut Env, real: &Pubkey, owner: Pubkey) -> Pubkey {
    let acc = env.svm.get_account(real).unwrap();
    let fake = Pubkey::new_unique();
    env.svm.set_account(fake, Account { owner, ..acc }).unwrap();
    fake
}

/// Nothing moved: no session, client balance and node counter unchanged.
fn assert_untouched(ctx: &Ctx) {
    let session = session_key(ctx, &ctx.client.pubkey(), SESSION_ID);
    let acc = ctx.env.svm.get_account(&session);
    assert!(acc.is_none_or(|a| a.owner != ctx.env.program_id));
    assert_eq!(token_balance(&ctx.env, &ctx.client_token), CLIENT_FUNDED);
    assert_eq!(node_state(ctx).active_sessions, 0);
}

#[test]
fn happy_path_opens_session() {
    let mut ctx = setup_session_env();
    let node_before = node_state(&ctx);
    let sol_before = ctx
        .env
        .svm
        .get_account(&ctx.client.pubkey())
        .unwrap()
        .lamports;
    let i = ix(&ctx);
    let meta = run(&mut ctx, i).unwrap();
    println!("open_session CU: {}", meta.compute_units_consumed);

    let program_id = ctx.env.program_id;
    let client = ctx.client.pubkey();
    let (session, bump) = session_address(&program_id, &client, &ctx.node, SESSION_ID);
    let (escrow, escrow_bump) = escrow_address(&program_id, &session);

    let acc = ctx.env.svm.get_account(&session).unwrap();
    assert_eq!(acc.owner, program_id);
    assert_eq!(acc.data.len(), Session::LEN);
    assert_eq!(Session::LEN, 131);
    let session_rent = ctx.env.svm.minimum_balance_for_rent_exemption(Session::LEN);
    assert_eq!(acc.lamports, session_rent);
    let clock_now = ctx.env.svm.get_sysvar::<Clock>().unix_timestamp;
    assert_eq!(clock_now, NOW);
    assert_eq!(
        Session::try_from_slice(&acc.data).unwrap(),
        Session {
            account_type: ACCOUNT_TYPE_SESSION,
            client,
            node: ctx.node,
            session_id: SESSION_ID,
            deposit: DEPOSIT,
            price_per_mb: PRICE_PER_MB,
            opened_at: clock_now,
            bump,
            escrow_bump,
            nonce: 0,
            _reserved: [0; 24],
        }
    );

    let escrow_acc = ctx.env.svm.get_account(&escrow).unwrap();
    assert_eq!(escrow_acc.owner, litesvm_token::TOKEN_ID);
    assert_eq!(escrow_acc.data.len(), TOKEN_ACCOUNT_LEN);
    let escrow_rent = ctx
        .env
        .svm
        .minimum_balance_for_rent_exemption(TOKEN_ACCOUNT_LEN);
    assert_eq!(escrow_acc.lamports, escrow_rent);
    let e = token_account(&ctx.env, &escrow);
    assert_eq!(e.mint, ctx.env.usdc_mint);
    assert_eq!(e.owner, session);
    assert_eq!(e.amount, DEPOSIT);
    assert_eq!(e.state, AccountState::Initialized);
    assert!(e.delegate.is_none());
    assert!(e.close_authority.is_none());

    assert_eq!(
        token_balance(&ctx.env, &ctx.client_token),
        CLIENT_FUNDED - DEPOSIT
    );

    let node_after = node_state(&ctx);
    assert_eq!(
        node_after,
        Node {
            active_sessions: 1,
            sessions_opened: 1,
            ..node_before
        }
    );

    // Client paid both rents plus one signature fee, nothing more.
    let sol_after = ctx.env.svm.get_account(&client).unwrap().lamports;
    assert_eq!(
        sol_before - sol_after,
        session_rent + escrow_rent + SIGNATURE_FEE
    );
}

#[test]
fn second_session_with_other_id_succeeds() {
    let mut ctx = setup_session_env();
    let i = ix(&ctx);
    run(&mut ctx, i).unwrap();
    let client = ctx.client.insecure_clone();
    let token = ctx.client_token;
    let i = ix_with(&ctx, &client, &token, SESSION_ID + 1, DEPOSIT);
    run(&mut ctx, i).unwrap();

    assert_eq!(node_state(&ctx).active_sessions, 2);
    assert_eq!(node_state(&ctx).sessions_opened, 2);
    assert_eq!(token_balance(&ctx.env, &token), CLIENT_FUNDED - 2 * DEPOSIT);
    for (nonce, id) in [SESSION_ID, SESSION_ID + 1].into_iter().enumerate() {
        let s = session_key(&ctx, &client.pubkey(), id);
        let state = Session::try_from_slice(&ctx.env.svm.get_account(&s).unwrap().data).unwrap();
        assert_eq!(state.session_id, id);
        assert_eq!(state.nonce, nonce as u64);
        assert_eq!(token_balance(&ctx.env, &escrow_key(&ctx, &s)), DEPOSIT);
    }
}

#[test]
fn fails_same_session_id_twice() {
    let mut ctx = setup_session_env();
    let i = ix(&ctx);
    run(&mut ctx, i).unwrap();
    let again = ix(&ctx);
    assert_metered_err(run(&mut ctx, again), 0, MeteredError::AlreadyInitialized);
    // The first session is untouched.
    let s = session_key(&ctx, &ctx.client.pubkey(), SESSION_ID);
    assert_eq!(token_balance(&ctx.env, &escrow_key(&ctx, &s)), DEPOSIT);
    assert_eq!(
        token_balance(&ctx.env, &ctx.client_token),
        CLIENT_FUNDED - DEPOSIT
    );
    assert_eq!(node_state(&ctx).active_sessions, 1);
}

#[test]
fn two_clients_same_session_id_both_succeed() {
    let mut ctx = setup_session_env();
    let i = ix(&ctx);
    run(&mut ctx, i).unwrap();
    let (other, other_token) = funded_client(&mut ctx.env, CLIENT_FUNDED);
    let i = ix_with(&ctx, &other, &other_token, SESSION_ID, DEPOSIT);
    send(&mut ctx.env.svm, &[i], &other, &[]).unwrap();

    let s1 = session_key(&ctx, &ctx.client.pubkey(), SESSION_ID);
    let s2 = session_key(&ctx, &other.pubkey(), SESSION_ID);
    assert_ne!(s1, s2);
    assert_eq!(token_balance(&ctx.env, &escrow_key(&ctx, &s1)), DEPOSIT);
    assert_eq!(token_balance(&ctx.env, &escrow_key(&ctx, &s2)), DEPOSIT);
    assert_eq!(
        token_balance(&ctx.env, &ctx.client_token),
        CLIENT_FUNDED - DEPOSIT
    );
    assert_eq!(
        token_balance(&ctx.env, &other_token),
        CLIENT_FUNDED - DEPOSIT
    );
    assert_eq!(node_state(&ctx).active_sessions, 2);
}

#[test]
fn prefunded_session_address_still_opens() {
    let mut ctx = setup_session_env();
    let session = session_key(&ctx, &ctx.client.pubkey(), SESSION_ID);
    let min0 = ctx.env.svm.minimum_balance_for_rent_exemption(0);
    ctx.env.svm.airdrop(&session, min0).unwrap();
    let i = ix(&ctx);
    run(&mut ctx, i).unwrap();
    let acc = ctx.env.svm.get_account(&session).unwrap();
    assert_eq!(acc.owner, ctx.env.program_id);
    assert_eq!(acc.data.len(), Session::LEN);
    assert_eq!(
        acc.lamports,
        ctx.env.svm.minimum_balance_for_rent_exemption(Session::LEN)
    );
    let state = Session::try_from_slice(&acc.data).unwrap();
    assert_eq!(state.deposit, DEPOSIT);
    assert_eq!(
        token_balance(&ctx.env, &escrow_key(&ctx, &session)),
        DEPOSIT
    );
    assert_eq!(
        token_balance(&ctx.env, &ctx.client_token),
        CLIENT_FUNDED - DEPOSIT
    );
    assert_eq!(node_state(&ctx).active_sessions, 1);
}

#[test]
fn prefunded_escrow_address_still_opens() {
    let mut ctx = setup_session_env();
    let session = session_key(&ctx, &ctx.client.pubkey(), SESSION_ID);
    let escrow = escrow_key(&ctx, &session);
    let min0 = ctx.env.svm.minimum_balance_for_rent_exemption(0);
    ctx.env.svm.airdrop(&escrow, min0).unwrap();
    let i = ix(&ctx);
    run(&mut ctx, i).unwrap();
    let e = token_account(&ctx.env, &escrow);
    assert_eq!(e.mint, ctx.env.usdc_mint);
    assert_eq!(e.owner, session);
    assert_eq!(e.amount, DEPOSIT);
    assert_eq!(
        ctx.env.svm.get_account(&escrow).unwrap().lamports,
        ctx.env
            .svm
            .minimum_balance_for_rent_exemption(TOKEN_ACCOUNT_LEN)
    );
}

#[test]
fn fails_escrow_already_exists() {
    let mut ctx = setup_session_env();
    let session = session_key(&ctx, &ctx.client.pubkey(), SESSION_ID);
    let escrow = escrow_key(&ctx, &session);
    let rent = ctx
        .env
        .svm
        .minimum_balance_for_rent_exemption(TOKEN_ACCOUNT_LEN);
    ctx.env
        .svm
        .set_account(
            escrow,
            Account {
                lamports: rent,
                data: vec![0; TOKEN_ACCOUNT_LEN],
                owner: litesvm_token::TOKEN_ID,
                executable: false,
                rent_epoch: 0,
            },
        )
        .unwrap();
    let i = ix(&ctx);
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::AlreadyInitialized);
    assert_untouched(&ctx);
}

#[test]
fn fails_wrong_token_program() {
    let mut ctx = setup_session_env();
    let mut i = ix(&ctx);
    i.accounts[7].pubkey = Pubkey::new_unique();
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidProgramId);
}

#[test]
fn fails_wrong_system_program() {
    let mut ctx = setup_session_env();
    let mut i = ix(&ctx);
    i.accounts[8].pubkey = Pubkey::new_unique();
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidProgramId);
}

#[test]
fn fails_config_not_owned_by_program() {
    let mut ctx = setup_session_env();
    let (config, _) = config_address(&ctx.env.program_id);
    let fake = copy_account(&mut ctx.env, &config, Pubkey::new_unique());
    let mut i = ix(&ctx);
    i.accounts[1].pubkey = fake;
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidOwner);
}

#[test]
fn fails_config_copy_at_other_address() {
    let mut ctx = setup_session_env();
    let (config, _) = config_address(&ctx.env.program_id);
    let program_id = ctx.env.program_id;
    let fake = copy_account(&mut ctx.env, &config, program_id);
    let mut i = ix(&ctx);
    i.accounts[1].pubkey = fake;
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidPda);
}

#[test]
fn fails_node_passed_as_config() {
    let mut ctx = setup_session_env();
    let mut i = ix(&ctx);
    i.accounts[1].pubkey = ctx.node;
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidAccountType);
}

#[test]
fn fails_node_not_owned_by_program() {
    let mut ctx = setup_session_env();
    let node = ctx.node;
    let fake = copy_account(&mut ctx.env, &node, Pubkey::new_unique());
    let mut i = ix(&ctx);
    i.accounts[2].pubkey = fake;
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidOwner);
}

#[test]
fn fails_config_passed_as_node() {
    let mut ctx = setup_session_env();
    let (config, _) = config_address(&ctx.env.program_id);
    let mut i = ix(&ctx);
    i.accounts[2].pubkey = config;
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidAccountType);
}

#[test]
fn fails_node_copy_at_other_address() {
    let mut ctx = setup_session_env();
    let node = ctx.node;
    let program_id = ctx.env.program_id;
    let fake = copy_account(&mut ctx.env, &node, program_id);
    // Use the session/escrow PDAs derived from the fake node so only the
    // node check can fail.
    let client = ctx.client.pubkey();
    let i = open_session(
        &program_id,
        &client,
        &fake,
        &ctx.client_token,
        &ctx.env.usdc_mint,
        SESSION_ID,
        DEPOSIT,
    );
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidPda);
    assert_untouched(&ctx);
}

#[test]
fn fails_node_not_registered() {
    let mut ctx = setup_session_env();
    let (unregistered, _) = node_address(&ctx.env.program_id, &Pubkey::new_unique());
    let client = ctx.client.pubkey();
    let i = open_session(
        &ctx.env.program_id,
        &client,
        &unregistered,
        &ctx.client_token,
        &ctx.env.usdc_mint,
        SESSION_ID,
        DEPOSIT,
    );
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidOwner);
    assert_untouched(&ctx);
}

#[test]
fn fails_wrong_session_pda() {
    let mut ctx = setup_session_env();
    let mut i = ix(&ctx);
    i.accounts[3].pubkey = Pubkey::new_unique();
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidPda);
}

#[test]
fn fails_session_pda_for_other_session_id() {
    let mut ctx = setup_session_env();
    let other = session_key(&ctx, &ctx.client.pubkey(), SESSION_ID + 1);
    let other_escrow = escrow_key(&ctx, &other);
    let mut i = ix(&ctx);
    i.accounts[3].pubkey = other;
    i.accounts[4].pubkey = other_escrow;
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidPda);
    assert_untouched(&ctx);
}

#[test]
fn fails_wrong_escrow_pda() {
    let mut ctx = setup_session_env();
    let mut i = ix(&ctx);
    i.accounts[4].pubkey = Pubkey::new_unique();
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidPda);
}

#[test]
fn fails_client_not_signer() {
    let mut ctx = setup_session_env();
    let payer = ctx.env.admin.insecure_clone();
    let mut i = ix(&ctx);
    i.accounts[0].is_signer = false;
    assert_metered_err(
        send(&mut ctx.env.svm, &[i], &payer, &[]),
        0,
        MeteredError::MissingSigner,
    );
    assert_untouched(&ctx);
}

#[test]
fn fails_client_not_writable() {
    let mut ctx = setup_session_env();
    let payer = ctx.env.admin.insecure_clone();
    let client = ctx.client.insecure_clone();
    let mut i = ix(&ctx);
    i.accounts[0].is_writable = false;
    assert_ix_err(
        send(&mut ctx.env.svm, &[i], &payer, &[&client]),
        0,
        InstructionError::InvalidAccountData,
    );
}

#[test]
fn fails_node_not_writable() {
    let mut ctx = setup_session_env();
    let mut i = ix(&ctx);
    i.accounts[2].is_writable = false;
    assert_ix_err(run(&mut ctx, i), 0, InstructionError::InvalidAccountData);
}

#[test]
fn fails_session_not_writable() {
    let mut ctx = setup_session_env();
    let mut i = ix(&ctx);
    i.accounts[3].is_writable = false;
    assert_ix_err(run(&mut ctx, i), 0, InstructionError::InvalidAccountData);
}

#[test]
fn fails_escrow_not_writable() {
    let mut ctx = setup_session_env();
    let mut i = ix(&ctx);
    i.accounts[4].is_writable = false;
    assert_ix_err(run(&mut ctx, i), 0, InstructionError::InvalidAccountData);
}

#[test]
fn fails_client_token_not_writable() {
    let mut ctx = setup_session_env();
    let mut i = ix(&ctx);
    i.accounts[5].is_writable = false;
    assert_ix_err(run(&mut ctx, i), 0, InstructionError::InvalidAccountData);
}

#[test]
fn fails_client_token_not_owned_by_token_program() {
    let mut ctx = setup_session_env();
    let token = ctx.client_token;
    let fake = copy_account(&mut ctx.env, &token, Pubkey::new_unique());
    let mut i = ix(&ctx);
    i.accounts[5].pubkey = fake;
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidOwner);
}

#[test]
fn fails_client_token_for_another_mint() {
    let mut ctx = setup_session_env();
    let admin = ctx.env.admin.insecure_clone();
    let other = CreateMint::new(&mut ctx.env.svm, &admin)
        .decimals(USDC_DECIMALS)
        .send()
        .unwrap();
    let wrong = CreateAccount::new(&mut ctx.env.svm, &admin, &other)
        .owner(&ctx.client.pubkey())
        .send()
        .unwrap();
    MintTo::new(&mut ctx.env.svm, &admin, &other, &wrong, CLIENT_FUNDED)
        .send()
        .unwrap();
    let client = ctx.client.insecure_clone();
    let i = ix_with(&ctx, &client, &wrong, SESSION_ID, DEPOSIT);
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidMint);
    assert_eq!(token_balance(&ctx.env, &wrong), CLIENT_FUNDED);
}

#[test]
fn fails_client_token_is_a_mint() {
    let mut ctx = setup_session_env();
    let mint = ctx.env.usdc_mint;
    let client = ctx.client.insecure_clone();
    let i = ix_with(&ctx, &client, &mint, SESSION_ID, DEPOSIT);
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidMint);
}

#[test]
fn fails_wrong_usdc_mint_account() {
    let mut ctx = setup_session_env();
    let admin = ctx.env.admin.insecure_clone();
    let other = CreateMint::new(&mut ctx.env.svm, &admin)
        .decimals(USDC_DECIMALS)
        .send()
        .unwrap();
    let mut i = ix(&ctx);
    i.accounts[6].pubkey = other;
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidMint);
}

#[test]
fn fails_deposit_zero() {
    let mut ctx = setup_session_env();
    let client = ctx.client.insecure_clone();
    let token = ctx.client_token;
    let i = ix_with(&ctx, &client, &token, SESSION_ID, 0);
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::InvalidArgument);
    assert_untouched(&ctx);
}

#[test]
fn fails_insufficient_usdc() {
    let mut ctx = setup_session_env();
    let client = ctx.client.insecure_clone();
    let token = ctx.client_token;
    let i = ix_with(&ctx, &client, &token, SESSION_ID, CLIENT_FUNDED + 1);
    assert_ix_err(
        run(&mut ctx, i),
        0,
        InstructionError::Custom(TOKEN_INSUFFICIENT_FUNDS),
    );
    assert_untouched(&ctx);
}

#[test]
fn deposit_entire_balance_succeeds() {
    let mut ctx = setup_session_env();
    let client = ctx.client.insecure_clone();
    let token = ctx.client_token;
    let i = ix_with(&ctx, &client, &token, SESSION_ID, CLIENT_FUNDED);
    run(&mut ctx, i).unwrap();
    let s = session_key(&ctx, &client.pubkey(), SESSION_ID);
    assert_eq!(
        token_balance(&ctx.env, &escrow_key(&ctx, &s)),
        CLIENT_FUNDED
    );
    assert_eq!(token_balance(&ctx.env, &token), 0);
}

#[test]
fn fails_client_token_owned_by_someone_else() {
    let mut ctx = setup_session_env();
    // A funded USDC account whose authority is not the client.
    let (_, someone_elses) = funded_client(&mut ctx.env, CLIENT_FUNDED);
    let client = ctx.client.insecure_clone();
    let i = ix_with(&ctx, &client, &someone_elses, SESSION_ID, DEPOSIT);
    assert_ix_err(
        run(&mut ctx, i),
        0,
        InstructionError::Custom(TOKEN_OWNER_MISMATCH),
    );
    assert_eq!(token_balance(&ctx.env, &someone_elses), CLIENT_FUNDED);
    assert_untouched(&ctx);
}

#[test]
fn fails_active_sessions_overflow() {
    let mut ctx = setup_session_env();
    let mut acc = ctx.env.svm.get_account(&ctx.node).unwrap();
    let mut state = Node::try_from_slice(&acc.data).unwrap();
    state.active_sessions = u32::MAX;
    acc.data = borsh::to_vec(&state).unwrap();
    let node = ctx.node;
    ctx.env.svm.set_account(node, acc).unwrap();
    let i = ix(&ctx);
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::MathOverflow);
    assert_eq!(node_state(&ctx).active_sessions, u32::MAX);
    assert_eq!(token_balance(&ctx.env, &ctx.client_token), CLIENT_FUNDED);
}

#[test]
fn fails_sessions_opened_overflow() {
    let mut ctx = setup_session_env();
    let mut acc = ctx.env.svm.get_account(&ctx.node).unwrap();
    let mut state = Node::try_from_slice(&acc.data).unwrap();
    state.sessions_opened = u64::MAX;
    acc.data = borsh::to_vec(&state).unwrap();
    let node = ctx.node;
    ctx.env.svm.set_account(node, acc).unwrap();
    let i = ix(&ctx);
    assert_metered_err(run(&mut ctx, i), 0, MeteredError::MathOverflow);
    assert_eq!(node_state(&ctx).sessions_opened, u64::MAX);
    assert_eq!(node_state(&ctx).active_sessions, 0);
    assert_eq!(token_balance(&ctx.env, &ctx.client_token), CLIENT_FUNDED);
}

#[test]
fn fails_truncated_instruction_data() {
    let mut ctx = setup_session_env();
    let mut i = ix(&ctx);
    assert_eq!(i.data.len(), 17);
    i.data.pop();
    assert_ix_err(
        run(&mut ctx, i),
        0,
        InstructionError::InvalidInstructionData,
    );
}

#[test]
fn fails_trailing_instruction_data() {
    let mut ctx = setup_session_env();
    let mut i = ix(&ctx);
    i.data.push(0);
    assert_ix_err(
        run(&mut ctx, i),
        0,
        InstructionError::InvalidInstructionData,
    );
}
