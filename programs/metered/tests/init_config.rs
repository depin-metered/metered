#![allow(clippy::result_large_err)]

mod common;

use borsh::BorshDeserialize;
use common::*;
use litesvm::types::TransactionResult;
use litesvm_token::{CreateAccount, CreateMint};
use metered::{
    error::MeteredError,
    instruction::{config_address, init_config},
    state::{Config, ACCOUNT_TYPE_CONFIG},
};
use solana_account::Account;
use solana_instruction_error::InstructionError;
use solana_keypair::Keypair;
use solana_program::{instruction::Instruction, pubkey::Pubkey};
use solana_signer::Signer;

fn challengers() -> [Pubkey; 3] {
    [Pubkey::new_unique(), Pubkey::default(), Pubkey::default()]
}

/// init_config with admin as payer and the given min_stake / slash_bps.
fn ix_with(env: &Env, min_stake: u64, slash_bps: u16) -> Instruction {
    let admin = env.admin.pubkey();
    init_config(
        &env.program_id,
        &admin,
        &admin,
        &env.usdc_mint,
        &env.treasury,
        min_stake,
        slash_bps,
        challengers(),
    )
}

fn ix(env: &Env) -> Instruction {
    ix_with(env, MIN_STAKE, SLASH_BPS)
}

/// init_config where a separate `payer` pays rent.
fn ix_payer(env: &Env, payer: &Pubkey) -> Instruction {
    init_config(
        &env.program_id,
        &env.admin.pubkey(),
        payer,
        &env.usdc_mint,
        &env.treasury,
        MIN_STAKE,
        SLASH_BPS,
        challengers(),
    )
}

fn run(env: &mut Env, ix: Instruction) -> TransactionResult {
    let admin = env.admin.insecure_clone();
    send(&mut env.svm, &[ix], &admin, &[])
}

fn funded(env: &mut Env) -> Keypair {
    let kp = Keypair::new();
    env.svm.airdrop(&kp.pubkey(), 1_000_000_000).unwrap();
    kp
}

#[test]
fn happy_path_creates_config() {
    let mut env = setup();
    let c = challengers();
    let admin = env.admin.pubkey();
    let ix = init_config(
        &env.program_id,
        &admin,
        &admin,
        &env.usdc_mint,
        &env.treasury,
        MIN_STAKE,
        SLASH_BPS,
        c,
    );
    let meta = run(&mut env, ix).unwrap();
    println!("init_config CU: {}", meta.compute_units_consumed);

    let (config_key, bump) = config_address(&env.program_id);
    let acc = env.svm.get_account(&config_key).unwrap();
    assert_eq!(acc.owner, env.program_id);
    assert_eq!(acc.data.len(), Config::LEN);
    assert_eq!(
        acc.lamports,
        env.svm.minimum_balance_for_rent_exemption(Config::LEN)
    );
    let config = Config::try_from_slice(&acc.data).unwrap();
    assert_eq!(
        config,
        Config {
            account_type: ACCOUNT_TYPE_CONFIG,
            admin,
            usdc_mint: env.usdc_mint,
            treasury: env.treasury,
            min_stake: MIN_STAKE,
            slash_bps: SLASH_BPS,
            challengers: c,
            bump,
            _reserved: [0; 64],
        }
    );
}

#[test]
fn separate_payer_pays_rent() {
    let mut env = setup();
    let payer = funded(&mut env);
    let admin = env.admin.insecure_clone();
    let ix = ix_payer(&env, &payer.pubkey());
    let before = env.svm.get_account(&payer.pubkey()).unwrap().lamports;
    send(&mut env.svm, &[ix], &admin, &[&payer]).unwrap();
    let after = env.svm.get_account(&payer.pubkey()).unwrap().lamports;
    assert_eq!(
        before - after,
        env.svm.minimum_balance_for_rent_exemption(Config::LEN)
    );
}

#[test]
fn prefunded_config_address_still_initializes() {
    let mut env = setup();
    let (config_key, _) = config_address(&env.program_id);
    let min0 = env.svm.minimum_balance_for_rent_exemption(0);
    env.svm.airdrop(&config_key, min0).unwrap();
    let i = ix(&env);
    run(&mut env, i).unwrap();
    let acc = env.svm.get_account(&config_key).unwrap();
    assert_eq!(acc.owner, env.program_id);
    assert_eq!(acc.data.len(), Config::LEN);
    assert_eq!(
        acc.lamports,
        env.svm.minimum_balance_for_rent_exemption(Config::LEN)
    );
}

#[test]
fn slash_bps_of_100_percent_is_allowed() {
    let mut env = setup();
    let i = ix_with(&env, MIN_STAKE, 10_000);
    run(&mut env, i).unwrap();
}

#[test]
fn fails_twice() {
    let mut env = setup();
    let i = ix(&env);
    run(&mut env, i).unwrap();
    let again = ix_with(&env, 1, 0);
    assert_metered_err(run(&mut env, again), 0, MeteredError::AlreadyInitialized);
}

#[test]
fn fails_slash_bps_over_100_percent() {
    let mut env = setup();
    let ix = ix_with(&env, MIN_STAKE, 10_001);
    assert_metered_err(run(&mut env, ix), 0, MeteredError::InvalidArgument);
}

#[test]
fn fails_admin_not_signer() {
    let mut env = setup();
    // Fee payer is someone else, admin meta is not a signer.
    let payer = funded(&mut env);
    let mut ix = ix_payer(&env, &payer.pubkey());
    ix.accounts[0].is_signer = false;
    assert_metered_err(
        send(&mut env.svm, &[ix], &payer, &[]),
        0,
        MeteredError::MissingSigner,
    );
}

#[test]
fn fails_payer_not_signer() {
    let mut env = setup();
    let payer = funded(&mut env);
    let mut ix = ix_payer(&env, &payer.pubkey());
    ix.accounts[1].is_signer = false;
    assert_metered_err(run(&mut env, ix), 0, MeteredError::MissingSigner);
}

#[test]
fn fails_payer_not_writable() {
    let mut env = setup();
    let payer = funded(&mut env);
    let mut ix = ix_payer(&env, &payer.pubkey());
    ix.accounts[1].is_writable = false;
    let admin = env.admin.insecure_clone();
    assert_ix_err(
        send(&mut env.svm, &[ix], &admin, &[&payer]),
        0,
        InstructionError::InvalidAccountData,
    );
}

#[test]
fn fails_config_not_writable() {
    let mut env = setup();
    let mut ix = ix(&env);
    ix.accounts[2].is_writable = false;
    assert_ix_err(run(&mut env, ix), 0, InstructionError::InvalidAccountData);
}

#[test]
fn fails_wrong_config_pda() {
    let mut env = setup();
    let mut ix = ix(&env);
    ix.accounts[2].pubkey = Pubkey::new_unique();
    assert_metered_err(run(&mut env, ix), 0, MeteredError::InvalidPda);
}

#[test]
fn fails_wrong_token_program() {
    let mut env = setup();
    let mut ix = ix(&env);
    ix.accounts[5].pubkey = Pubkey::new_unique();
    assert_metered_err(run(&mut env, ix), 0, MeteredError::InvalidProgramId);
}

#[test]
fn fails_wrong_system_program() {
    let mut env = setup();
    let mut ix = ix(&env);
    ix.accounts[6].pubkey = Pubkey::new_unique();
    assert_metered_err(run(&mut env, ix), 0, MeteredError::InvalidProgramId);
}

/// Copy `real` to a new address with a different owner.
fn fake_owner_copy(env: &mut Env, real: &Pubkey) -> Pubkey {
    let acc = env.svm.get_account(real).unwrap();
    let fake = Pubkey::new_unique();
    env.svm
        .set_account(
            fake,
            Account {
                owner: Pubkey::new_unique(),
                ..acc
            },
        )
        .unwrap();
    fake
}

#[test]
fn fails_mint_not_owned_by_token_program() {
    let mut env = setup();
    let real = env.usdc_mint;
    let fake = fake_owner_copy(&mut env, &real);
    let mut ix = ix(&env);
    ix.accounts[3].pubkey = fake;
    assert_metered_err(run(&mut env, ix), 0, MeteredError::InvalidOwner);
}

#[test]
fn fails_mint_wrong_decimals() {
    let mut env = setup();
    let admin = env.admin.insecure_clone();
    let mint9 = CreateMint::new(&mut env.svm, &admin)
        .decimals(9)
        .send()
        .unwrap();
    let treasury9 = CreateAccount::new(&mut env.svm, &admin, &mint9)
        .owner(&admin.pubkey())
        .send()
        .unwrap();
    let mut ix = ix(&env);
    ix.accounts[3].pubkey = mint9;
    ix.accounts[4].pubkey = treasury9;
    assert_metered_err(run(&mut env, ix), 0, MeteredError::InvalidMint);
}

#[test]
fn fails_mint_is_a_token_account() {
    let mut env = setup();
    let mut ix = ix(&env);
    ix.accounts[3].pubkey = env.treasury;
    assert_metered_err(run(&mut env, ix), 0, MeteredError::InvalidMint);
}

#[test]
fn fails_treasury_not_owned_by_token_program() {
    let mut env = setup();
    let real = env.treasury;
    let fake = fake_owner_copy(&mut env, &real);
    let mut ix = ix(&env);
    ix.accounts[4].pubkey = fake;
    assert_metered_err(run(&mut env, ix), 0, MeteredError::InvalidOwner);
}

#[test]
fn fails_treasury_for_another_mint() {
    let mut env = setup();
    let admin = env.admin.insecure_clone();
    let other = CreateMint::new(&mut env.svm, &admin)
        .decimals(USDC_DECIMALS)
        .send()
        .unwrap();
    let wrong_treasury = CreateAccount::new(&mut env.svm, &admin, &other)
        .owner(&admin.pubkey())
        .send()
        .unwrap();
    let mut ix = ix(&env);
    ix.accounts[4].pubkey = wrong_treasury;
    assert_metered_err(run(&mut env, ix), 0, MeteredError::InvalidMint);
}

#[test]
fn fails_treasury_is_a_mint() {
    let mut env = setup();
    let mut ix = ix(&env);
    ix.accounts[4].pubkey = env.usdc_mint;
    assert_metered_err(run(&mut env, ix), 0, MeteredError::InvalidMint);
}

#[test]
fn prefunded_above_rent_exemption_needs_no_top_up() {
    let mut env = setup();
    let (config_key, _) = config_address(&env.program_id);
    let plenty = env.svm.minimum_balance_for_rent_exemption(Config::LEN) + 1_000;
    env.svm.airdrop(&config_key, plenty).unwrap();
    let i = ix(&env);
    run(&mut env, i).unwrap();
    let acc = env.svm.get_account(&config_key).unwrap();
    assert_eq!(acc.owner, env.program_id);
    assert_eq!(acc.lamports, plenty);
}

#[test]
fn fails_min_stake_zero() {
    let mut env = setup();
    let ix = ix_with(&env, 0, SLASH_BPS);
    assert_metered_err(run(&mut env, ix), 0, MeteredError::InvalidArgument);
}

#[test]
fn fails_duplicate_challengers() {
    let mut env = setup();
    let dup = Pubkey::new_unique();
    let admin = env.admin.pubkey();
    let ix = init_config(
        &env.program_id,
        &admin,
        &admin,
        &env.usdc_mint,
        &env.treasury,
        MIN_STAKE,
        SLASH_BPS,
        [dup, Pubkey::default(), dup],
    );
    assert_metered_err(run(&mut env, ix), 0, MeteredError::InvalidArgument);
}

/// Copy `real` to a new address, still owned by SPL Token, with zeroed data
/// (an uninitialized mint or token account of the right size).
fn uninitialized_copy(env: &mut Env, real: &Pubkey) -> Pubkey {
    let acc = env.svm.get_account(real).unwrap();
    let fake = Pubkey::new_unique();
    let data = vec![0; acc.data.len()];
    env.svm.set_account(fake, Account { data, ..acc }).unwrap();
    fake
}

#[test]
fn fails_mint_uninitialized() {
    let mut env = setup();
    let real = env.usdc_mint;
    let fake = uninitialized_copy(&mut env, &real);
    let mut ix = ix(&env);
    ix.accounts[3].pubkey = fake;
    assert_metered_err(run(&mut env, ix), 0, MeteredError::InvalidMint);
}

#[test]
fn fails_treasury_uninitialized() {
    let mut env = setup();
    let real = env.treasury;
    let fake = uninitialized_copy(&mut env, &real);
    let mut ix = ix(&env);
    ix.accounts[4].pubkey = fake;
    assert_metered_err(run(&mut env, ix), 0, MeteredError::InvalidMint);
}

#[test]
fn fails_trailing_instruction_data() {
    let mut env = setup();
    let mut ix = ix(&env);
    ix.data.push(0);
    assert_ix_err(
        run(&mut env, ix),
        0,
        InstructionError::InvalidInstructionData,
    );
}

#[test]
fn fails_truncated_instruction_data() {
    let mut env = setup();
    let mut ix = ix(&env);
    ix.data.pop();
    assert_ix_err(
        run(&mut env, ix),
        0,
        InstructionError::InvalidInstructionData,
    );
}
