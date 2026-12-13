#![allow(dead_code, clippy::result_large_err)]

use litesvm::{types::TransactionResult, LiteSVM};
use litesvm_token::{spl_token::state::Account as TokenAccount, CreateAccount, CreateMint, MintTo};
use metered::{error::MeteredError, instruction};
use solana_instruction_error::InstructionError;
use solana_keypair::Keypair;
use solana_program::{instruction::Instruction, pubkey::Pubkey};
use solana_signer::Signer;
use solana_transaction::Transaction;
use solana_transaction_error::TransactionError;

pub const USDC_DECIMALS: u8 = 6;
pub const MIN_STAKE: u64 = 100_000_000; // 100 USDC
pub const SLASH_BPS: u16 = 1_000; // 10%

pub struct Env {
    pub svm: LiteSVM,
    pub program_id: Pubkey,
    pub admin: Keypair,
    pub usdc_mint: Pubkey,
    pub treasury: Pubkey,
}

pub fn so_path() -> String {
    format!(
        "{}/../../target/deploy/metered.so",
        env!("CARGO_MANIFEST_DIR")
    )
}

/// Fresh SVM with the program loaded, a funded admin, a 6-decimal test USDC
/// mint (admin is mint authority) and a treasury token account.
pub fn setup() -> Env {
    let mut svm = LiteSVM::new();
    let program_id = Pubkey::new_unique();
    svm.add_program_from_file(program_id, so_path())
        .expect("build with cargo build-sbf first");
    let admin = Keypair::new();
    svm.airdrop(&admin.pubkey(), 10_000_000_000).unwrap();
    let usdc_mint = CreateMint::new(&mut svm, &admin)
        .decimals(USDC_DECIMALS)
        .send()
        .unwrap();
    let treasury = CreateAccount::new(&mut svm, &admin, &usdc_mint)
        .owner(&admin.pubkey())
        .send()
        .unwrap();
    Env {
        svm,
        program_id,
        admin,
        usdc_mint,
        treasury,
    }
}

pub fn send(
    svm: &mut LiteSVM,
    ixs: &[Instruction],
    payer: &Keypair,
    signers: &[&Keypair],
) -> TransactionResult {
    svm.expire_blockhash();
    let mut all: Vec<&Keypair> = vec![payer];
    all.extend_from_slice(signers);
    let tx = Transaction::new_signed_with_payer(
        ixs,
        Some(&payer.pubkey()),
        &all,
        svm.latest_blockhash(),
    );
    svm.send_transaction(tx)
}

/// Assert the transaction failed in instruction `ix_index` with `expected`.
pub fn assert_ix_err(result: TransactionResult, ix_index: u8, expected: InstructionError) {
    match result {
        Ok(_) => panic!("expected {expected:?}, transaction succeeded"),
        Err(e) => assert_eq!(
            e.err,
            TransactionError::InstructionError(ix_index, expected),
            "logs: {:#?}",
            e.meta.logs
        ),
    }
}

pub fn assert_metered_err(result: TransactionResult, ix_index: u8, expected: MeteredError) {
    assert_ix_err(result, ix_index, InstructionError::Custom(expected as u32));
}

/// Run init_config with admin as payer, MIN_STAKE and SLASH_BPS, no challengers.
pub fn init_config(env: &mut Env) {
    let admin = env.admin.insecure_clone();
    let ix = instruction::init_config(
        &env.program_id,
        &admin.pubkey(),
        &admin.pubkey(),
        &env.usdc_mint,
        &env.treasury,
        MIN_STAKE,
        SLASH_BPS,
        [Pubkey::default(); 3],
    );
    send(&mut env.svm, &[ix], &admin, &[]).unwrap();
}

/// New operator with 10 SOL and a USDC token account holding `usdc_amount`
/// micro-USDC. Returns (operator, operator token account).
pub fn funded_operator(env: &mut Env, usdc_amount: u64) -> (Keypair, Pubkey) {
    let operator = Keypair::new();
    env.svm.airdrop(&operator.pubkey(), 10_000_000_000).unwrap();
    let admin = env.admin.insecure_clone();
    let token = CreateAccount::new(&mut env.svm, &admin, &env.usdc_mint)
        .owner(&operator.pubkey())
        .send()
        .unwrap();
    if usdc_amount > 0 {
        MintTo::new(&mut env.svm, &admin, &env.usdc_mint, &token, usdc_amount)
            .send()
            .unwrap();
    }
    (operator, token)
}

/// Unpacked SPL token account at `key`.
pub fn token_account(env: &Env, key: &Pubkey) -> TokenAccount {
    litesvm_token::get_spl_account(&env.svm, key).unwrap()
}

pub fn token_balance(env: &Env, key: &Pubkey) -> u64 {
    token_account(env, key).amount
}

/// New client with 10 SOL and a USDC token account holding `usdc_amount`
/// micro-USDC. Returns (client, client token account).
pub fn funded_client(env: &mut Env, usdc_amount: u64) -> (Keypair, Pubkey) {
    funded_operator(env, usdc_amount)
}

/// Run register_node for `operator` from `operator_token`. Returns the Node PDA.
pub fn register_node(
    env: &mut Env,
    operator: &Keypair,
    operator_token: &Pubkey,
    stake: u64,
    price_per_mb: u64,
) -> Pubkey {
    let ix = instruction::register_node(
        &env.program_id,
        &operator.pubkey(),
        operator_token,
        &env.usdc_mint,
        stake,
        price_per_mb,
    );
    send(&mut env.svm, &[ix], operator, &[]).unwrap();
    instruction::node_address(&env.program_id, &operator.pubkey()).0
}

/// Run open_session for `client` from `client_token` against `node`.
/// Returns the Session PDA.
pub fn open_session(
    env: &mut Env,
    client: &Keypair,
    client_token: &Pubkey,
    node: &Pubkey,
    session_id: u64,
    deposit: u64,
) -> Pubkey {
    let ix = instruction::open_session(
        &env.program_id,
        &client.pubkey(),
        node,
        client_token,
        &env.usdc_mint,
        session_id,
        deposit,
    );
    send(&mut env.svm, &[ix], client, &[]).unwrap();
    instruction::session_address(&env.program_id, &client.pubkey(), node, session_id).0
}
