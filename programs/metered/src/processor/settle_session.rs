use borsh::{BorshDeserialize, BorshSerialize};
use solana_program::{
    account_info::{next_account_info, AccountInfo},
    entrypoint::ProgramResult,
    program::invoke_signed,
    program_error::ProgramError,
    pubkey::Pubkey,
};
use solana_program_pack::Pack;
use spl_token_interface::{instruction as token_instruction, state::Account as TokenAccount};

use super::{check_program_id, check_signer, check_writable, load_config, load_node};
use crate::{
    ed25519::verify_receipt,
    error::MeteredError,
    state::{Session, ACCOUNT_TYPE_SESSION, ESCROW_SEED, SESSION_SEED},
};

const BYTES_PER_MB: u128 = 1_000_000;

pub fn process(
    program_id: &Pubkey,
    accounts: &[AccountInfo],
    cumulative_bytes: u64,
) -> ProgramResult {
    let iter = &mut accounts.iter();
    let operator = next_account_info(iter)?;
    let config = next_account_info(iter)?;
    let node = next_account_info(iter)?;
    let session = next_account_info(iter)?;
    let escrow = next_account_info(iter)?;
    let operator_token = next_account_info(iter)?;
    let client_token = next_account_info(iter)?;
    let client = next_account_info(iter)?;
    let instructions_sysvar = next_account_info(iter)?;
    let token_program = next_account_info(iter)?;

    check_program_id(token_program, &spl_token_interface::id())?;
    check_program_id(
        instructions_sysvar,
        &solana_sdk_ids::sysvar::instructions::id(),
    )?;

    let config_state = load_config(program_id, config)?;
    let mut node_state = load_node(program_id, node)?;
    let session_state = load_session(program_id, session)?;

    // escrow: PDA from the stored bump, an SPL Token account.
    let escrow_key = Pubkey::create_program_address(
        &[
            ESCROW_SEED,
            session.key.as_ref(),
            &[session_state.escrow_bump],
        ],
        program_id,
    )
    .map_err(|_| MeteredError::InvalidPda)?;
    if *escrow.key != escrow_key {
        return Err(MeteredError::InvalidPda.into());
    }
    if escrow.owner != token_program.key
        || operator_token.owner != token_program.key
        || client_token.owner != token_program.key
    {
        return Err(MeteredError::InvalidOwner.into());
    }

    check_signer(operator)?;
    check_writable(node)?;
    check_writable(session)?;
    check_writable(escrow)?;
    check_writable(operator_token)?;
    check_writable(client_token)?;
    check_writable(client)?;

    // Bindings between the accounts and the stored session/node fields.
    if *node.key != session_state.node
        || *operator.key != node_state.operator
        || *client.key != session_state.client
    {
        return Err(MeteredError::AccountMismatch.into());
    }

    let payee = TokenAccount::unpack(&operator_token.try_borrow_data()?)
        .map_err(|_| MeteredError::InvalidMint)?;
    if payee.mint != config_state.usdc_mint {
        return Err(MeteredError::InvalidMint.into());
    }
    let refund_to = TokenAccount::unpack(&client_token.try_borrow_data()?)
        .map_err(|_| MeteredError::InvalidMint)?;
    if refund_to.mint != config_state.usdc_mint {
        return Err(MeteredError::InvalidMint.into());
    }
    if refund_to.owner != session_state.client {
        return Err(MeteredError::AccountMismatch.into());
    }
    let escrow_balance = TokenAccount::unpack(&escrow.try_borrow_data()?)
        .map_err(|_| MeteredError::InvalidMint)?
        .amount;

    // A 0-byte settle owes the node nothing, so it needs no client receipt.
    if cumulative_bytes > 0 {
        verify_receipt(
            instructions_sysvar,
            program_id,
            session.key,
            &session_state.client,
            session_state.nonce,
            cumulative_bytes,
        )?;
    }

    let owed = amount_owed(
        cumulative_bytes,
        session_state.price_per_mb,
        session_state.deposit,
    )?;
    // Real balance, not the stored deposit: dust sent to the escrow goes back
    // to the client and cannot block close_account.
    let refund = escrow_balance
        .checked_sub(owed)
        .ok_or(MeteredError::MathOverflow)?;

    let id_bytes = session_state.session_id.to_le_bytes();
    let session_seeds: &[&[u8]] = &[
        SESSION_SEED,
        session_state.client.as_ref(),
        session_state.node.as_ref(),
        &id_bytes,
        &[session_state.bump],
    ];

    if owed > 0 {
        invoke_signed(
            &token_instruction::transfer(
                token_program.key,
                escrow.key,
                operator_token.key,
                session.key,
                &[],
                owed,
            )?,
            &[escrow.clone(), operator_token.clone(), session.clone()],
            &[session_seeds],
        )?;
    }
    if refund > 0 {
        invoke_signed(
            &token_instruction::transfer(
                token_program.key,
                escrow.key,
                client_token.key,
                session.key,
                &[],
                refund,
            )?,
            &[escrow.clone(), client_token.clone(), session.clone()],
            &[session_seeds],
        )?;
    }
    invoke_signed(
        &token_instruction::close_account(
            token_program.key,
            escrow.key,
            client.key,
            session.key,
            &[],
        )?,
        &[escrow.clone(), client.clone(), session.clone()],
        &[session_seeds],
    )?;

    node_state.active_sessions = node_state
        .active_sessions
        .checked_sub(1)
        .ok_or(MeteredError::MathOverflow)?;
    node_state.serialize(&mut &mut node.try_borrow_mut_data()?[..])?;

    // Close the session: all lamports to the client, then hand it back to
    // the System program with no data.
    let lamports = session.lamports();
    let client_lamports = client
        .lamports()
        .checked_add(lamports)
        .ok_or(MeteredError::MathOverflow)?;
    **client.try_borrow_mut_lamports()? = client_lamports;
    **session.try_borrow_mut_lamports()? = 0;
    session.assign(&solana_system_interface::program::id());
    session.resize(0)?;
    Ok(())
}

/// `min(deposit, cumulative_bytes * price_per_mb / 1_000_000)`, rounded down.
fn amount_owed(
    cumulative_bytes: u64,
    price_per_mb: u64,
    deposit: u64,
) -> Result<u64, ProgramError> {
    let raw = u128::from(cumulative_bytes)
        .checked_mul(u128::from(price_per_mb))
        .ok_or(MeteredError::MathOverflow)?
        .checked_div(BYTES_PER_MB)
        .ok_or(MeteredError::MathOverflow)?;
    // raw > u64::MAX means it is larger than any deposit.
    Ok(u64::try_from(raw).map_or(deposit, |r| r.min(deposit)))
}

/// Validate and load a Session account: owner, discriminator and length,
/// then the key re-derived from the stored fields and bump.
fn load_session(program_id: &Pubkey, session: &AccountInfo) -> Result<Session, ProgramError> {
    if session.owner != program_id {
        return Err(MeteredError::InvalidOwner.into());
    }
    let data = session.try_borrow_data()?;
    if data.len() != Session::LEN || data[0] != ACCOUNT_TYPE_SESSION {
        return Err(MeteredError::InvalidAccountType.into());
    }
    let state = Session::try_from_slice(&data).map_err(|_| MeteredError::InvalidAccountType)?;
    let expected = Pubkey::create_program_address(
        &[
            SESSION_SEED,
            state.client.as_ref(),
            state.node.as_ref(),
            &state.session_id.to_le_bytes(),
            &[state.bump],
        ],
        program_id,
    )
    .map_err(|_| MeteredError::InvalidPda)?;
    if *session.key != expected {
        return Err(MeteredError::InvalidPda.into());
    }
    Ok(state)
}
