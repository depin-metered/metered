use borsh::BorshSerialize;
use solana_program::{
    account_info::{next_account_info, AccountInfo},
    entrypoint::ProgramResult,
    program::invoke_signed,
    pubkey::Pubkey,
};
use solana_program_pack::Pack;
use spl_token_interface::{instruction as token_instruction, state::Account as TokenAccount};

use super::{check_program_id, check_signer, check_writable, load_config, load_node};
use crate::{
    error::MeteredError,
    state::{NODE_SEED, STAKE_VAULT_SEED},
};

pub fn process(program_id: &Pubkey, accounts: &[AccountInfo]) -> ProgramResult {
    let iter = &mut accounts.iter();
    let operator = next_account_info(iter)?;
    let config = next_account_info(iter)?;
    let node = next_account_info(iter)?;
    let stake_vault = next_account_info(iter)?;
    let operator_token = next_account_info(iter)?;
    let token_program = next_account_info(iter)?;

    check_program_id(token_program, &spl_token_interface::id())?;

    let config_state = load_config(program_id, config)?;
    let mut node_state = load_node(program_id, node)?;
    // Before the vault checks: a tombstone's vault is already closed.
    if node_state.deregistered {
        return Err(MeteredError::NodeDeregistered.into());
    }

    // stake_vault: PDA from the stored bump, an SPL Token account.
    let vault_key = Pubkey::create_program_address(
        &[
            STAKE_VAULT_SEED,
            node.key.as_ref(),
            &[node_state.vault_bump],
        ],
        program_id,
    )
    .map_err(|_| MeteredError::InvalidPda)?;
    if *stake_vault.key != vault_key {
        return Err(MeteredError::InvalidPda.into());
    }
    if stake_vault.owner != token_program.key || operator_token.owner != token_program.key {
        return Err(MeteredError::InvalidOwner.into());
    }

    check_signer(operator)?;
    check_writable(operator)?;
    check_writable(node)?;
    check_writable(stake_vault)?;
    check_writable(operator_token)?;

    if *operator.key != node_state.operator {
        return Err(MeteredError::AccountMismatch.into());
    }
    let payee = TokenAccount::unpack(&operator_token.try_borrow_data()?)
        .map_err(|_| MeteredError::InvalidMint)?;
    if payee.mint != config_state.usdc_mint {
        return Err(MeteredError::InvalidMint.into());
    }

    if node_state.active_sessions != 0 {
        return Err(MeteredError::NodeHasActiveSessions.into());
    }

    // Real balance, not stake_amount: dust sent to the vault goes to the
    // operator and cannot block close_account.
    let balance = TokenAccount::unpack(&stake_vault.try_borrow_data()?)
        .map_err(|_| MeteredError::InvalidAccountType)?
        .amount;

    let node_seeds: &[&[u8]] = &[NODE_SEED, operator.key.as_ref(), &[node_state.bump]];
    if balance > 0 {
        invoke_signed(
            &token_instruction::transfer(
                token_program.key,
                stake_vault.key,
                operator_token.key,
                node.key,
                &[],
                balance,
            )?,
            &[stake_vault.clone(), operator_token.clone(), node.clone()],
            &[node_seeds],
        )?;
    }
    invoke_signed(
        &token_instruction::close_account(
            token_program.key,
            stake_vault.key,
            operator.key,
            node.key,
            &[],
        )?,
        &[stake_vault.clone(), operator.clone(), node.clone()],
        &[node_seeds],
    )?;

    // Tombstone: keep the account and sessions_opened.
    node_state.stake_amount = 0;
    node_state.deregistered = true;
    node_state.serialize(&mut &mut node.try_borrow_mut_data()?[..])?;
    Ok(())
}
