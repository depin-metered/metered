//! Create a 6-decimal test USDC mint and a treasury token account, call
//! `init_config`, then print the stored Config.
//!
//! All of it goes in one transaction, so a failed `init_config` leaves no
//! stray mint behind. If Config already exists, the script only prints it.
//!
//! Env, from the shell or from a `.env` file in the current directory or a
//! parent (shell values win):
//!   METERED_RPC_URL        required; refused if it contains "mainnet"
//!   METERED_PROGRAM_ID      default: the devnet id in docs/deployments.md
//!   METERED_PAYER_KEYPAIR   default: ~/.config/solana/id.json (admin + payer)
//!
//! Run: cd scripts && METERED_RPC_URL=https://api.devnet.solana.com cargo run --bin init_config

use std::{env, error::Error, str::FromStr};

use borsh::BorshDeserialize;
use metered::{
    instruction::{config_address, init_config},
    state::Config,
};
use solana_commitment_config::CommitmentConfig;
use solana_keypair::{read_keypair_file, Keypair};
use solana_program::pubkey::Pubkey;
use solana_program_pack::Pack;
use solana_rpc_client::rpc_client::RpcClient;
use solana_signer::Signer;
use solana_transaction::Transaction;
use spl_token_interface::state::{Account as TokenAccount, Mint};

const DEVNET_PROGRAM_ID: &str = "Aq3cD2JGDYdpvdGqfqiH2G8w92xyisNjR12zgGwNGo91";
const USDC_DECIMALS: u8 = 6;
// GUESS: the spec gives no demo min_stake. 1 USDC keeps devnet tests cheap.
const MIN_STAKE: u64 = 1_000_000;
// Spec demo value: 10%.
const SLASH_BPS: u16 = 1_000;

fn main() -> Result<(), Box<dyn Error>> {
    // A missing .env is fine; a malformed one is an error.
    match dotenvy::dotenv() {
        Ok(_) => {}
        Err(e) if e.not_found() => {}
        Err(e) => return Err(format!("cannot parse .env: {e}").into()),
    }
    let rpc_url = env::var("METERED_RPC_URL").map_err(|_| "set METERED_RPC_URL")?;
    if rpc_url.to_lowercase().contains("mainnet") {
        return Err(format!("refusing mainnet RPC URL: {rpc_url}").into());
    }
    let program_id = Pubkey::from_str(
        &env::var("METERED_PROGRAM_ID").unwrap_or_else(|_| DEVNET_PROGRAM_ID.to_string()),
    )?;
    let keypair_path = env::var("METERED_PAYER_KEYPAIR").unwrap_or_else(|_| {
        format!(
            "{}/.config/solana/id.json",
            env::var("HOME").unwrap_or_default()
        )
    });
    let admin = read_keypair_file(&keypair_path)
        .map_err(|e| format!("cannot load payer keypair from {keypair_path}: {e}"))?;

    let rpc = RpcClient::new_with_commitment(rpc_url.clone(), CommitmentConfig::confirmed());
    let (config, _) = config_address(&program_id);

    println!("RPC:        {rpc_url}");
    println!("Program:    {program_id}");
    println!("Admin:      {}", admin.pubkey());
    println!("Config PDA: {config}");

    if rpc.get_account(&config).is_ok() {
        println!("\nConfig already exists; nothing sent.");
    } else {
        let mint = Keypair::new();
        let treasury = Keypair::new();
        // GUESS: the admin wallet is challenger 0 so slashing can be tried in
        // Week 5. Config cannot be changed after init.
        let challengers = [admin.pubkey(), Pubkey::default(), Pubkey::default()];
        let token_program = spl_token_interface::id();

        let ixs = vec![
            // Mint: authority = admin, no freeze authority (review finding 5).
            solana_system_interface::instruction::create_account(
                &admin.pubkey(),
                &mint.pubkey(),
                rpc.get_minimum_balance_for_rent_exemption(Mint::LEN)?,
                Mint::LEN as u64,
                &token_program,
            ),
            spl_token_interface::instruction::initialize_mint2(
                &token_program,
                &mint.pubkey(),
                &admin.pubkey(),
                None,
                USDC_DECIMALS,
            )?,
            // ``Treasury``: owned by the admin wallet (review finding 2).
            solana_system_interface::instruction::create_account(
                &admin.pubkey(),
                &treasury.pubkey(),
                rpc.get_minimum_balance_for_rent_exemption(TokenAccount::LEN)?,
                TokenAccount::LEN as u64,
                &token_program,
            ),
            spl_token_interface::instruction::initialize_account3(
                &token_program,
                &treasury.pubkey(),
                &mint.pubkey(),
                &admin.pubkey(),
            )?,
            init_config(
                &program_id,
                &admin.pubkey(),
                &admin.pubkey(),
                &mint.pubkey(),
                &treasury.pubkey(),
                MIN_STAKE,
                SLASH_BPS,
                challengers,
            ),
        ];

        let tx = Transaction::new_signed_with_payer(
            &ixs,
            Some(&admin.pubkey()),
            &[&admin, &mint, &treasury],
            rpc.get_latest_blockhash()?,
        );
        let sig = rpc.send_and_confirm_transaction(&tx)?;
        println!("\nCreated mint, treasury and Config. Tx: {sig}");
    }

    let data = rpc.get_account(&config)?.data;
    let cfg = Config::try_from_slice(&data)?;
    let usdc = |micro: u64| format!("{}.{:06} USDC", micro / 1_000_000, micro % 1_000_000);
    println!("\nStored Config ({} bytes)", data.len());
    println!("  account_type: {}", cfg.account_type);
    println!("  admin:        {}", cfg.admin);
    println!("  usdc_mint:    {}", cfg.usdc_mint);
    println!("  treasury:     {}", cfg.treasury);
    println!(
        "  min_stake:    {} ({})",
        cfg.min_stake,
        usdc(cfg.min_stake)
    );
    println!(
        "  slash_bps:    {} ({}%)",
        cfg.slash_bps,
        cfg.slash_bps as f64 / 100.0
    );
    for (i, c) in cfg.challengers.iter().enumerate() {
        let shown = if *c == Pubkey::default() {
            "(empty)".to_string()
        } else {
            c.to_string()
        };
        println!("  challenger {i}: {shown}");
    }
    println!("  bump:         {}", cfg.bump);
    if cfg.admin != admin.pubkey() {
        println!("\nWARNING: admin is not your wallet. Someone else initialized Config.");
    }
    Ok(())
}
