use borsh::BorshSerialize;
use solana_program::{
    account_info::{next_account_info, AccountInfo},
    entrypoint::ProgramResult,
    pubkey::Pubkey,
};
use solana_program_pack::Pack;
use spl_token_interface::state::{Account as TokenAccount, Mint};

use super::{check_program_id, check_signer, check_writable, create_pda_account};
use crate::{
    error::MeteredError,
    state::{Config, ACCOUNT_TYPE_CONFIG, CONFIG_SEED},
};

pub const USDC_DECIMALS: u8 = 6;
pub const MAX_BPS: u16 = 10_000;

pub fn process(
    program_id: &Pubkey,
    accounts: &[AccountInfo],
    min_stake: u64,
    slash_bps: u16,
    challengers: [Pubkey; 3],
) -> ProgramResult {
    let iter = &mut accounts.iter();
    let admin = next_account_info(iter)?;
    let payer = next_account_info(iter)?;
    let config = next_account_info(iter)?;
    let usdc_mint = next_account_info(iter)?;
    let treasury = next_account_info(iter)?;
    let token_program = next_account_info(iter)?;
    let system_program = next_account_info(iter)?;

    // Program ids first: every later owner check relies on the real token id.
    check_program_id(token_program, &spl_token_interface::id())?;
    check_program_id(system_program, &solana_system_interface::program::id())?;

    // config: PDA, not yet initialized, writable.
    let (config_key, bump) = Pubkey::find_program_address(&[CONFIG_SEED], program_id);
    if *config.key != config_key {
        return Err(MeteredError::InvalidPda.into());
    }
    if config.owner == program_id {
        return Err(MeteredError::AlreadyInitialized.into());
    }

    check_signer(admin)?;
    check_signer(payer)?;
    check_writable(payer)?;
    check_writable(config)?;

    // usdc_mint: an initialized SPL Token mint with 6 decimals.
    if usdc_mint.owner != token_program.key {
        return Err(MeteredError::InvalidOwner.into());
    }
    let mint =
        Mint::unpack(&usdc_mint.try_borrow_data()?).map_err(|_| MeteredError::InvalidMint)?;
    if mint.decimals != USDC_DECIMALS {
        return Err(MeteredError::InvalidMint.into());
    }

    // treasury: an initialized SPL Token account of that mint.
    if treasury.owner != token_program.key {
        return Err(MeteredError::InvalidOwner.into());
    }
    let treasury_state = TokenAccount::unpack(&treasury.try_borrow_data()?)
        .map_err(|_| MeteredError::InvalidMint)?;
    if treasury_state.mint != *usdc_mint.key {
        return Err(MeteredError::InvalidMint.into());
    }

    if slash_bps > MAX_BPS || min_stake == 0 {
        return Err(MeteredError::InvalidArgument.into());
    }
    // Default pubkey marks an empty slot; real challengers must be distinct.
    for (i, c) in challengers.iter().enumerate() {
        if *c != Pubkey::default() && challengers[i + 1..].contains(c) {
            return Err(MeteredError::InvalidArgument.into());
        }
    }

    create_pda_account(
        payer,
        config,
        system_program,
        program_id,
        Config::LEN,
        &[CONFIG_SEED, &[bump]],
    )?;

    let state = Config {
        account_type: ACCOUNT_TYPE_CONFIG,
        admin: *admin.key,
        usdc_mint: *usdc_mint.key,
        treasury: *treasury.key,
        min_stake,
        slash_bps,
        challengers,
        bump,
        _reserved: [0; 64],
    };
    state.serialize(&mut &mut config.try_borrow_mut_data()?[..])?;
    Ok(())
}
