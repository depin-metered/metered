use borsh::BorshSerialize;
use solana_program::{
    account_info::{next_account_info, AccountInfo},
    entrypoint::ProgramResult,
    program::invoke,
    pubkey::Pubkey,
};
use solana_program_pack::Pack;
use spl_token_interface::{instruction as token_instruction, state::Account as TokenAccount};

use super::{
    check_program_id, check_signer, check_writable, create_pda_account, load_config, load_node,
};
use crate::{
    error::MeteredError,
    state::{Node, ACCOUNT_TYPE_NODE, NODE_SEED, STAKE_VAULT_SEED},
};

pub fn process(
    program_id: &Pubkey,
    accounts: &[AccountInfo],
    stake_amount: u64,
    price_per_mb: u64,
) -> ProgramResult {
    let iter = &mut accounts.iter();
    let operator = next_account_info(iter)?;
    let config = next_account_info(iter)?;
    let node = next_account_info(iter)?;
    let stake_vault = next_account_info(iter)?;
    let operator_token = next_account_info(iter)?;
    let usdc_mint = next_account_info(iter)?;
    let token_program = next_account_info(iter)?;
    let system_program = next_account_info(iter)?;

    check_program_id(token_program, &spl_token_interface::id())?;
    check_program_id(system_program, &solana_system_interface::program::id())?;

    let config_state = load_config(program_id, config)?;

    // node and vault: canonical PDAs, not yet created.
    let (node_key, node_bump) =
        Pubkey::find_program_address(&[NODE_SEED, operator.key.as_ref()], program_id);
    if *node.key != node_key {
        return Err(MeteredError::InvalidPda.into());
    }
    let (vault_key, vault_bump) =
        Pubkey::find_program_address(&[STAKE_VAULT_SEED, node_key.as_ref()], program_id);
    if *stake_vault.key != vault_key {
        return Err(MeteredError::InvalidPda.into());
    }
    // A live Node cannot register twice; a tombstone (deregistered) Node is
    // re-registered in place and keeps its history.
    let previous = if node.owner == program_id {
        let prev = load_node(program_id, node)?;
        if !prev.deregistered || prev.operator != *operator.key {
            return Err(MeteredError::AlreadyInitialized.into());
        }
        Some(prev)
    } else {
        None
    };

    // operator_token: an SPL Token account of the configured mint.
    if operator_token.owner != token_program.key {
        return Err(MeteredError::InvalidOwner.into());
    }

    check_signer(operator)?;
    check_writable(operator)?;
    check_writable(node)?;
    check_writable(stake_vault)?;
    check_writable(operator_token)?;

    let source = TokenAccount::unpack(&operator_token.try_borrow_data()?)
        .map_err(|_| MeteredError::InvalidMint)?;
    if source.mint != config_state.usdc_mint {
        return Err(MeteredError::InvalidMint.into());
    }
    if *usdc_mint.key != config_state.usdc_mint {
        return Err(MeteredError::InvalidMint.into());
    }

    if stake_amount < config_state.min_stake {
        return Err(MeteredError::StakeTooLow.into());
    }
    // GUESS: a zero price is rejected; a free node earns nothing on settle.
    if price_per_mb == 0 {
        return Err(MeteredError::InvalidArgument.into());
    }

    if previous.is_none() {
        let node_seeds: &[&[u8]] = &[NODE_SEED, operator.key.as_ref(), &[node_bump]];
        create_pda_account(
            operator,
            node,
            system_program,
            program_id,
            Node::LEN,
            node_seeds,
        )?;
    }

    let vault_seeds: &[&[u8]] = &[STAKE_VAULT_SEED, node_key.as_ref(), &[vault_bump]];
    create_pda_account(
        operator,
        stake_vault,
        system_program,
        token_program.key,
        TokenAccount::LEN,
        vault_seeds,
    )?;
    invoke(
        &token_instruction::initialize_account3(
            token_program.key,
            stake_vault.key,
            usdc_mint.key,
            &node_key,
        )?,
        &[stake_vault.clone(), usdc_mint.clone()],
    )?;

    invoke(
        &token_instruction::transfer(
            token_program.key,
            operator_token.key,
            stake_vault.key,
            operator.key,
            &[],
            stake_amount,
        )?,
        &[
            operator_token.clone(),
            stake_vault.clone(),
            operator.clone(),
        ],
    )?;

    // GUESS: reputation and slashed_total are operator history and survive
    // re-registration. sessions_opened must survive (receipt replay).
    let (reputation, slashed_total, sessions_opened, bump) =
        previous.as_ref().map_or((0, 0, 0, node_bump), |p| {
            (p.reputation, p.slashed_total, p.sessions_opened, p.bump)
        });
    let state = Node {
        account_type: ACCOUNT_TYPE_NODE,
        operator: *operator.key,
        stake_amount,
        active_sessions: 0,
        reputation,
        slashed_total,
        price_per_mb,
        bump,
        vault_bump,
        sessions_opened,
        deregistered: false,
        _reserved: [0; 55],
    };
    state.serialize(&mut &mut node.try_borrow_mut_data()?[..])?;
    Ok(())
}
