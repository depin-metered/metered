use borsh::BorshDeserialize;
use solana_program::{
    account_info::AccountInfo,
    entrypoint::ProgramResult,
    program::{invoke, invoke_signed},
    program_error::ProgramError,
    pubkey::Pubkey,
    rent::Rent,
    sysvar::Sysvar,
};
use solana_system_interface::instruction as system_instruction;

use crate::{
    error::MeteredError,
    instruction::MeteredInstruction,
    state::{Config, Node, ACCOUNT_TYPE_CONFIG, ACCOUNT_TYPE_NODE, CONFIG_SEED, NODE_SEED},
};

pub mod deregister_node;
pub mod init_config;
pub mod open_session;
pub mod register_node;
pub mod settle_session;

pub fn process(program_id: &Pubkey, accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    let ix = MeteredInstruction::try_from_slice(data)
        .map_err(|_| ProgramError::InvalidInstructionData)?;
    match ix {
        MeteredInstruction::InitConfig {
            min_stake,
            slash_bps,
            challengers,
        } => init_config::process(program_id, accounts, min_stake, slash_bps, challengers),
        MeteredInstruction::RegisterNode {
            stake_amount,
            price_per_mb,
        } => register_node::process(program_id, accounts, stake_amount, price_per_mb),
        MeteredInstruction::OpenSession {
            session_id,
            deposit,
        } => open_session::process(program_id, accounts, session_id, deposit),
        MeteredInstruction::SettleSession { cumulative_bytes } => {
            settle_session::process(program_id, accounts, cumulative_bytes)
        }
        MeteredInstruction::DeregisterNode => deregister_node::process(program_id, accounts),
    }
}

pub(crate) fn check_signer(account: &AccountInfo) -> ProgramResult {
    if !account.is_signer {
        return Err(MeteredError::MissingSigner.into());
    }
    Ok(())
}

pub(crate) fn check_writable(account: &AccountInfo) -> ProgramResult {
    if !account.is_writable {
        return Err(ProgramError::InvalidAccountData);
    }
    Ok(())
}

pub(crate) fn check_program_id(account: &AccountInfo, expected: &Pubkey) -> ProgramResult {
    if account.key != expected {
        return Err(MeteredError::InvalidProgramId.into());
    }
    Ok(())
}

/// Create a program-owned PDA account of `space` bytes, rent exempt.
/// Works even if someone pre-funded the address with lamports, which would
/// make a plain `create_account` fail forever.
pub(crate) fn create_pda_account<'a>(
    payer: &AccountInfo<'a>,
    new_account: &AccountInfo<'a>,
    system_program: &AccountInfo<'a>,
    owner: &Pubkey,
    space: usize,
    signer_seeds: &[&[u8]],
) -> ProgramResult {
    if new_account.owner != &solana_system_interface::program::id() || !new_account.data_is_empty()
    {
        return Err(MeteredError::AlreadyInitialized.into());
    }
    let required = Rent::get()?.minimum_balance(space);
    let current = new_account.lamports();
    if current == 0 {
        return invoke_signed(
            &system_instruction::create_account(
                payer.key,
                new_account.key,
                required,
                space as u64,
                owner,
            ),
            &[payer.clone(), new_account.clone(), system_program.clone()],
            &[signer_seeds],
        );
    }
    let top_up = required.saturating_sub(current);
    if top_up > 0 {
        invoke(
            &system_instruction::transfer(payer.key, new_account.key, top_up),
            &[payer.clone(), new_account.clone(), system_program.clone()],
        )?;
    }
    invoke_signed(
        &system_instruction::allocate(new_account.key, space as u64),
        &[new_account.clone(), system_program.clone()],
        &[signer_seeds],
    )?;
    invoke_signed(
        &system_instruction::assign(new_account.key, owner),
        &[new_account.clone(), system_program.clone()],
        &[signer_seeds],
    )
}

/// Validate and load the Config account: owner, discriminator, then the key
/// re-derived from the stored bump.
pub(crate) fn load_config(
    program_id: &Pubkey,
    config: &AccountInfo,
) -> Result<Config, ProgramError> {
    if config.owner != program_id {
        return Err(MeteredError::InvalidOwner.into());
    }
    let data = config.try_borrow_data()?;
    if data.len() != Config::LEN || data[0] != ACCOUNT_TYPE_CONFIG {
        return Err(MeteredError::InvalidAccountType.into());
    }
    let state = Config::try_from_slice(&data).map_err(|_| MeteredError::InvalidAccountType)?;
    let expected = Pubkey::create_program_address(&[CONFIG_SEED, &[state.bump]], program_id)
        .map_err(|_| MeteredError::InvalidPda)?;
    if *config.key != expected {
        return Err(MeteredError::InvalidPda.into());
    }
    Ok(state)
}

/// Validate and load a Node account: owner, discriminator, then the key
/// re-derived from the stored operator and bump.
pub(crate) fn load_node(program_id: &Pubkey, node: &AccountInfo) -> Result<Node, ProgramError> {
    if node.owner != program_id {
        return Err(MeteredError::InvalidOwner.into());
    }
    let data = node.try_borrow_data()?;
    if data.len() != Node::LEN || data[0] != ACCOUNT_TYPE_NODE {
        return Err(MeteredError::InvalidAccountType.into());
    }
    let state = Node::try_from_slice(&data).map_err(|_| MeteredError::InvalidAccountType)?;
    let expected = Pubkey::create_program_address(
        &[NODE_SEED, state.operator.as_ref(), &[state.bump]],
        program_id,
    )
    .map_err(|_| MeteredError::InvalidPda)?;
    if *node.key != expected {
        return Err(MeteredError::InvalidPda.into());
    }
    Ok(state)
}
