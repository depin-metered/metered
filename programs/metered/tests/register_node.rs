#![allow(clippy::result_large_err)]

mod common;

use borsh::BorshDeserialize;
use common::*;
use litesvm::types::TransactionResult;
use litesvm_token::{spl_token::state::AccountState, CreateAccount, CreateMint, MintTo};
use metered::{
    error::MeteredError,
    instruction::{config_address, node_address, register_node, stake_vault_address},
    state::{Node, ACCOUNT_TYPE_NODE},
};
use solana_account::Account;
use solana_instruction_error::InstructionError;
use solana_keypair::Keypair;
use solana_program::{instruction::Instruction, pubkey::Pubkey};
use solana_signer::Signer;

const PRICE_PER_MB: u64 = 1_000; // 0.001 USDC per MB
const STAKE: u64 = 150_000_000; // 150 USDC
const FUNDED: u64 = 200_000_000; // 200 USDC
const TOKEN_ACCOUNT_LEN: usize = 165;
const SIGNATURE_FEE: u64 = 5_000;

// SPL Token error codes surfaced through CPI.
const TOKEN_INSUFFICIENT_FUNDS: u32 = 1;
const TOKEN_OWNER_MISMATCH: u32 = 4;

/// Config initialized and an operator holding FUNDED micro-USDC.
fn setup_registered_env() -> (Env, Keypair, Pubkey) {
    let mut env = setup();
    init_config(&mut env);
    let (operator, token) = funded_operator(&mut env, FUNDED);
    (env, operator, token)
}

fn ix_with(env: &Env, operator: &Keypair, token: &Pubkey, stake: u64, price: u64) -> Instruction {
    register_node(
        &env.program_id,
        &operator.pubkey(),
        token,
        &env.usdc_mint,
        stake,
        price,
    )
}

fn ix(env: &Env, operator: &Keypair, token: &Pubkey) -> Instruction {
    ix_with(env, operator, token, STAKE, PRICE_PER_MB)
}

fn run(env: &mut Env, operator: &Keypair, ix: Instruction) -> TransactionResult {
    send(&mut env.svm, &[ix], operator, &[])
}

fn node_key(env: &Env, operator: &Keypair) -> Pubkey {
    node_address(&env.program_id, &operator.pubkey()).0
}

fn vault_key(env: &Env, operator: &Keypair) -> Pubkey {
    stake_vault_address(&env.program_id, &node_key(env, operator)).0
}

/// Copy `real` to a new address owned by `owner`.
fn copy_account(env: &mut Env, real: &Pubkey, owner: Pubkey) -> Pubkey {
    let acc = env.svm.get_account(real).unwrap();
    let fake = Pubkey::new_unique();
    env.svm.set_account(fake, Account { owner, ..acc }).unwrap();
    fake
}

#[test]
fn happy_path_registers_node() {
    let (mut env, operator, token) = setup_registered_env();
    let sol_before = env.svm.get_account(&operator.pubkey()).unwrap().lamports;
    let i = ix(&env, &operator, &token);
    let meta = run(&mut env, &operator, i).unwrap();
    println!("register_node CU: {}", meta.compute_units_consumed);

    let (node, bump) = node_address(&env.program_id, &operator.pubkey());
    let (vault, vault_bump) = stake_vault_address(&env.program_id, &node);

    let acc = env.svm.get_account(&node).unwrap();
    assert_eq!(acc.owner, env.program_id);
    assert_eq!(acc.data.len(), Node::LEN);
    let node_rent = env.svm.minimum_balance_for_rent_exemption(Node::LEN);
    assert_eq!(acc.lamports, node_rent);
    let state = Node::try_from_slice(&acc.data).unwrap();
    assert_eq!(
        state,
        Node {
            account_type: ACCOUNT_TYPE_NODE,
            operator: operator.pubkey(),
            stake_amount: STAKE,
            active_sessions: 0,
            reputation: 0,
            slashed_total: 0,
            price_per_mb: PRICE_PER_MB,
            bump,
            vault_bump,
            sessions_opened: 0,
            deregistered: false,
            _reserved: [0; 55],
        }
    );

    let vault_acc = env.svm.get_account(&vault).unwrap();
    assert_eq!(vault_acc.owner, litesvm_token::TOKEN_ID);
    assert_eq!(vault_acc.data.len(), TOKEN_ACCOUNT_LEN);
    let vault_rent = env
        .svm
        .minimum_balance_for_rent_exemption(TOKEN_ACCOUNT_LEN);
    assert_eq!(vault_acc.lamports, vault_rent);
    let v = token_account(&env, &vault);
    assert_eq!(v.mint, env.usdc_mint);
    assert_eq!(v.owner, node);
    assert_eq!(v.amount, STAKE);
    assert_eq!(v.state, AccountState::Initialized);
    assert!(v.delegate.is_none());
    assert!(v.close_authority.is_none());

    assert_eq!(token_balance(&env, &token), FUNDED - STAKE);

    // Operator paid both rents plus one signature fee, nothing more.
    let sol_after = env.svm.get_account(&operator.pubkey()).unwrap().lamports;
    assert_eq!(
        sol_before - sol_after,
        node_rent + vault_rent + SIGNATURE_FEE
    );
}

#[test]
fn stake_exactly_min_stake_succeeds() {
    let (mut env, operator, token) = setup_registered_env();
    let i = ix_with(&env, &operator, &token, MIN_STAKE, PRICE_PER_MB);
    run(&mut env, &operator, i).unwrap();
    let vault = vault_key(&env, &operator);
    assert_eq!(token_balance(&env, &vault), MIN_STAKE);
    assert_eq!(token_balance(&env, &token), FUNDED - MIN_STAKE);
}

#[test]
fn fails_stake_below_min_stake() {
    let (mut env, operator, token) = setup_registered_env();
    let i = ix_with(&env, &operator, &token, MIN_STAKE - 1, PRICE_PER_MB);
    assert_metered_err(run(&mut env, &operator, i), 0, MeteredError::StakeTooLow);
}

#[test]
fn fails_price_per_mb_zero() {
    let (mut env, operator, token) = setup_registered_env();
    let i = ix_with(&env, &operator, &token, STAKE, 0);
    assert_metered_err(
        run(&mut env, &operator, i),
        0,
        MeteredError::InvalidArgument,
    );
}

#[test]
fn fails_twice() {
    let (mut env, operator, token) = setup_registered_env();
    let i = ix_with(&env, &operator, &token, MIN_STAKE, PRICE_PER_MB);
    run(&mut env, &operator, i).unwrap();
    let again = ix_with(&env, &operator, &token, MIN_STAKE, PRICE_PER_MB);
    assert_metered_err(
        run(&mut env, &operator, again),
        0,
        MeteredError::AlreadyInitialized,
    );
    // The first registration is untouched.
    let vault = vault_key(&env, &operator);
    assert_eq!(token_balance(&env, &vault), MIN_STAKE);
    assert_eq!(token_balance(&env, &token), FUNDED - MIN_STAKE);
}

#[test]
fn prefunded_node_address_still_registers() {
    let (mut env, operator, token) = setup_registered_env();
    let node = node_key(&env, &operator);
    let min0 = env.svm.minimum_balance_for_rent_exemption(0);
    env.svm.airdrop(&node, min0).unwrap();
    let i = ix(&env, &operator, &token);
    run(&mut env, &operator, i).unwrap();
    let acc = env.svm.get_account(&node).unwrap();
    assert_eq!(acc.owner, env.program_id);
    assert_eq!(acc.data.len(), Node::LEN);
    assert_eq!(
        acc.lamports,
        env.svm.minimum_balance_for_rent_exemption(Node::LEN)
    );
    let state = Node::try_from_slice(&acc.data).unwrap();
    assert_eq!(state.stake_amount, STAKE);
    assert_eq!(token_balance(&env, &vault_key(&env, &operator)), STAKE);
}

#[test]
fn fails_vault_already_exists() {
    let (mut env, operator, token) = setup_registered_env();
    let vault = vault_key(&env, &operator);
    // Occupy the vault address with an SPL Token-owned account.
    let rent = env
        .svm
        .minimum_balance_for_rent_exemption(TOKEN_ACCOUNT_LEN);
    env.svm
        .set_account(
            vault,
            Account {
                lamports: rent,
                data: vec![0; TOKEN_ACCOUNT_LEN],
                owner: litesvm_token::TOKEN_ID,
                executable: false,
                rent_epoch: 0,
            },
        )
        .unwrap();
    let i = ix(&env, &operator, &token);
    assert_metered_err(
        run(&mut env, &operator, i),
        0,
        MeteredError::AlreadyInitialized,
    );
}

#[test]
fn fails_wrong_token_program() {
    let (mut env, operator, token) = setup_registered_env();
    let mut i = ix(&env, &operator, &token);
    i.accounts[6].pubkey = Pubkey::new_unique();
    assert_metered_err(
        run(&mut env, &operator, i),
        0,
        MeteredError::InvalidProgramId,
    );
}

#[test]
fn fails_wrong_system_program() {
    let (mut env, operator, token) = setup_registered_env();
    let mut i = ix(&env, &operator, &token);
    i.accounts[7].pubkey = Pubkey::new_unique();
    assert_metered_err(
        run(&mut env, &operator, i),
        0,
        MeteredError::InvalidProgramId,
    );
}

#[test]
fn fails_config_not_initialized() {
    let mut env = setup();
    let (operator, token) = funded_operator(&mut env, FUNDED);
    let i = ix(&env, &operator, &token);
    assert_metered_err(run(&mut env, &operator, i), 0, MeteredError::InvalidOwner);
}

#[test]
fn fails_config_not_owned_by_program() {
    let (mut env, operator, token) = setup_registered_env();
    let (config, _) = config_address(&env.program_id);
    let fake = copy_account(&mut env, &config, Pubkey::new_unique());
    let mut i = ix(&env, &operator, &token);
    i.accounts[1].pubkey = fake;
    assert_metered_err(run(&mut env, &operator, i), 0, MeteredError::InvalidOwner);
}

#[test]
fn fails_config_copy_at_other_address() {
    let (mut env, operator, token) = setup_registered_env();
    let (config, _) = config_address(&env.program_id);
    let program_id = env.program_id;
    let fake = copy_account(&mut env, &config, program_id);
    let mut i = ix(&env, &operator, &token);
    i.accounts[1].pubkey = fake;
    assert_metered_err(run(&mut env, &operator, i), 0, MeteredError::InvalidPda);
}

#[test]
fn fails_config_wrong_account_type() {
    let (mut env, operator, token) = setup_registered_env();
    let (config, _) = config_address(&env.program_id);
    let mut acc = env.svm.get_account(&config).unwrap();
    acc.data[0] = ACCOUNT_TYPE_NODE;
    env.svm.set_account(config, acc).unwrap();
    let i = ix(&env, &operator, &token);
    assert_metered_err(
        run(&mut env, &operator, i),
        0,
        MeteredError::InvalidAccountType,
    );
}

#[test]
fn fails_wrong_node_pda() {
    let (mut env, operator, token) = setup_registered_env();
    let mut i = ix(&env, &operator, &token);
    i.accounts[2].pubkey = Pubkey::new_unique();
    assert_metered_err(run(&mut env, &operator, i), 0, MeteredError::InvalidPda);
}

#[test]
fn fails_node_pda_of_another_operator() {
    let (mut env, operator, token) = setup_registered_env();
    let other = Pubkey::new_unique();
    let (other_node, _) = node_address(&env.program_id, &other);
    let (other_vault, _) = stake_vault_address(&env.program_id, &other_node);
    let mut i = ix(&env, &operator, &token);
    i.accounts[2].pubkey = other_node;
    i.accounts[3].pubkey = other_vault;
    assert_metered_err(run(&mut env, &operator, i), 0, MeteredError::InvalidPda);
}

#[test]
fn fails_wrong_vault_pda() {
    let (mut env, operator, token) = setup_registered_env();
    let mut i = ix(&env, &operator, &token);
    i.accounts[3].pubkey = Pubkey::new_unique();
    assert_metered_err(run(&mut env, &operator, i), 0, MeteredError::InvalidPda);
}

#[test]
fn fails_operator_not_signer() {
    let (mut env, operator, token) = setup_registered_env();
    let payer = env.admin.insecure_clone();
    let mut i = ix(&env, &operator, &token);
    i.accounts[0].is_signer = false;
    assert_metered_err(
        send(&mut env.svm, &[i], &payer, &[]),
        0,
        MeteredError::MissingSigner,
    );
}

#[test]
fn fails_operator_not_writable() {
    let (mut env, operator, token) = setup_registered_env();
    let payer = env.admin.insecure_clone();
    let mut i = ix(&env, &operator, &token);
    i.accounts[0].is_writable = false;
    assert_ix_err(
        send(&mut env.svm, &[i], &payer, &[&operator]),
        0,
        InstructionError::InvalidAccountData,
    );
}

#[test]
fn fails_node_not_writable() {
    let (mut env, operator, token) = setup_registered_env();
    let mut i = ix(&env, &operator, &token);
    i.accounts[2].is_writable = false;
    assert_ix_err(
        run(&mut env, &operator, i),
        0,
        InstructionError::InvalidAccountData,
    );
}

#[test]
fn fails_vault_not_writable() {
    let (mut env, operator, token) = setup_registered_env();
    let mut i = ix(&env, &operator, &token);
    i.accounts[3].is_writable = false;
    assert_ix_err(
        run(&mut env, &operator, i),
        0,
        InstructionError::InvalidAccountData,
    );
}

#[test]
fn fails_operator_token_not_writable() {
    let (mut env, operator, token) = setup_registered_env();
    let mut i = ix(&env, &operator, &token);
    i.accounts[4].is_writable = false;
    assert_ix_err(
        run(&mut env, &operator, i),
        0,
        InstructionError::InvalidAccountData,
    );
}

#[test]
fn fails_operator_token_not_owned_by_token_program() {
    let (mut env, operator, token) = setup_registered_env();
    let fake = copy_account(&mut env, &token, Pubkey::new_unique());
    let mut i = ix(&env, &operator, &token);
    i.accounts[4].pubkey = fake;
    assert_metered_err(run(&mut env, &operator, i), 0, MeteredError::InvalidOwner);
}

#[test]
fn fails_operator_token_for_another_mint() {
    let (mut env, operator, _) = setup_registered_env();
    let admin = env.admin.insecure_clone();
    let other = CreateMint::new(&mut env.svm, &admin)
        .decimals(USDC_DECIMALS)
        .send()
        .unwrap();
    let wrong = CreateAccount::new(&mut env.svm, &admin, &other)
        .owner(&operator.pubkey())
        .send()
        .unwrap();
    MintTo::new(&mut env.svm, &admin, &other, &wrong, FUNDED)
        .send()
        .unwrap();
    let i = ix(&env, &operator, &wrong);
    assert_metered_err(run(&mut env, &operator, i), 0, MeteredError::InvalidMint);
}

#[test]
fn fails_operator_token_is_a_mint() {
    let (mut env, operator, _) = setup_registered_env();
    let mint = env.usdc_mint;
    let i = ix(&env, &operator, &mint);
    assert_metered_err(run(&mut env, &operator, i), 0, MeteredError::InvalidMint);
}

#[test]
fn fails_wrong_usdc_mint_account() {
    let (mut env, operator, token) = setup_registered_env();
    let admin = env.admin.insecure_clone();
    let other = CreateMint::new(&mut env.svm, &admin)
        .decimals(USDC_DECIMALS)
        .send()
        .unwrap();
    let mut i = ix(&env, &operator, &token);
    i.accounts[5].pubkey = other;
    assert_metered_err(run(&mut env, &operator, i), 0, MeteredError::InvalidMint);
}

#[test]
fn fails_operator_token_owned_by_someone_else() {
    let (mut env, operator, _) = setup_registered_env();
    // A USDC account with funds, but its authority is not the operator.
    let (_, someone_elses) = funded_operator(&mut env, FUNDED);
    let i = ix(&env, &operator, &someone_elses);
    assert_ix_err(
        run(&mut env, &operator, i),
        0,
        InstructionError::Custom(TOKEN_OWNER_MISMATCH),
    );
    assert_eq!(token_balance(&env, &someone_elses), FUNDED);
    assert!(env.svm.get_account(&node_key(&env, &operator)).is_none());
}

#[test]
fn fails_insufficient_usdc() {
    let mut env = setup();
    init_config(&mut env);
    let (operator, token) = funded_operator(&mut env, MIN_STAKE - 1);
    let i = ix_with(&env, &operator, &token, MIN_STAKE, PRICE_PER_MB);
    assert_ix_err(
        run(&mut env, &operator, i),
        0,
        InstructionError::Custom(TOKEN_INSUFFICIENT_FUNDS),
    );
    assert_eq!(token_balance(&env, &token), MIN_STAKE - 1);
    assert!(env.svm.get_account(&node_key(&env, &operator)).is_none());
}

#[test]
fn prefunded_vault_address_still_registers() {
    let (mut env, operator, token) = setup_registered_env();
    let vault = vault_key(&env, &operator);
    let min0 = env.svm.minimum_balance_for_rent_exemption(0);
    env.svm.airdrop(&vault, min0).unwrap();
    let i = ix(&env, &operator, &token);
    run(&mut env, &operator, i).unwrap();
    let state = token_account(&env, &vault);
    assert_eq!(state.mint, env.usdc_mint);
    assert_eq!(state.owner, node_key(&env, &operator));
    assert_eq!(state.amount, STAKE);
    assert!(state.delegate.is_none());
    assert!(state.close_authority.is_none());
}

#[test]
fn fails_config_wrong_length() {
    let (mut env, operator, token) = setup_registered_env();
    let (config, _) = config_address(&env.program_id);
    let mut acc = env.svm.get_account(&config).unwrap();
    acc.data.push(0);
    env.svm.set_account(config, acc).unwrap();
    let i = ix(&env, &operator, &token);
    assert_metered_err(
        run(&mut env, &operator, i),
        0,
        MeteredError::InvalidAccountType,
    );
}
