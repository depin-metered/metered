use borsh::{BorshDeserialize, BorshSerialize};
use solana_program::{
    account_info::{next_account_info, AccountInfo},
    clock::Clock,
    entrypoint::ProgramResult,
    program::invoke,
    program_error::ProgramError,
    pubkey::Pubkey,
    sysvar::Sysvar,
};
use solana_program_pack::Pack;
use spl_token_interface::{instruction as token_instruction, state::Account as TokenAccount};

use super::{check_program_id, check_signer, check_writable, create_pda_account, load_config};
use crate::{
    error::MeteredError,
    state::{
        Node, Session, ACCOUNT_TYPE_NODE, ACCOUNT_TYPE_SESSION, ESCROW_SEED, NODE_SEED,
        SESSION_SEED,
    },
};

pub fn process(
    program_id: &Pubkey,
    accounts: &[AccountInfo],
    session_id: u64,
    deposit: u64,
) -> ProgramResult {
    let iter = &mut accounts.iter();
    let client = next_account_info(iter)?;
    let config = next_account_info(iter)?;
    let node = next_account_info(iter)?;
    let session = next_account_info(iter)?;
    let escrow = next_account_info(iter)?;
    let client_token = next_account_info(iter)?;
    let usdc_mint = next_account_info(iter)?;
    let token_program = next_account_info(iter)?;
    let system_program = next_account_info(iter)?;

    check_program_id(token_program, &spl_token_interface::id())?;
    check_program_id(system_program, &solana_system_interface::program::id())?;

    let config_state = load_config(program_id, config)?;
    let mut node_state = load_node(program_id, node)?;

    // session and escrow: canonical PDAs, not yet created.
    let id_bytes = session_id.to_le_bytes();
    let (session_key, session_bump) = Pubkey::find_program_address(
        &[
            SESSION_SEED,
            client.key.as_ref(),
            node.key.as_ref(),
            &id_bytes,
        ],
        program_id,
    );
    if *session.key != session_key {
        return Err(MeteredError::InvalidPda.into());
    }
    let (escrow_key, escrow_bump) =
        Pubkey::find_program_address(&[ESCROW_SEED, session_key.as_ref()], program_id);
    if *escrow.key != escrow_key {
        return Err(MeteredError::InvalidPda.into());
    }
    if session.owner == program_id {
        return Err(MeteredError::AlreadyInitialized.into());
    }

    // client_token: an SPL Token account of the configured mint.
    if client_token.owner != token_program.key {
        return Err(MeteredError::InvalidOwner.into());
    }

    check_signer(client)?;
    check_writable(client)?;
    check_writable(node)?;
    check_writable(session)?;
    check_writable(escrow)?;
    check_writable(client_token)?;

    let source = TokenAccount::unpack(&client_token.try_borrow_data()?)
        .map_err(|_| MeteredError::InvalidMint)?;
    if source.mint != config_state.usdc_mint {
        return Err(MeteredError::InvalidMint.into());
    }
    if *usdc_mint.key != config_state.usdc_mint {
        return Err(MeteredError::InvalidMint.into());
    }

    // GUESS: a zero deposit is rejected; it could never pay the node.
    if deposit == 0 {
        return Err(MeteredError::InvalidArgument.into());
    }
    node_state.active_sessions = node_state
        .active_sessions
        .checked_add(1)
        .ok_or(MeteredError::MathOverflow)?;

    let session_seeds: &[&[u8]] = &[
        SESSION_SEED,
        client.key.as_ref(),
        node.key.as_ref(),
        &id_bytes,
        &[session_bump],
    ];
    create_pda_account(
        client,
        session,
        system_program,
        program_id,
        Session::LEN,
        session_seeds,
    )?;

    let escrow_seeds: &[&[u8]] = &[ESCROW_SEED, session_key.as_ref(), &[escrow_bump]];
    create_pda_account(
        client,
        escrow,
        system_program,
        token_program.key,
        TokenAccount::LEN,
        escrow_seeds,
    )?;
    invoke(
        &token_instruction::initialize_account3(
            token_program.key,
            escrow.key,
            usdc_mint.key,
            &session_key,
        )?,
        &[escrow.clone(), usdc_mint.clone()],
    )?;

    invoke(
        &token_instruction::transfer(
            token_program.key,
            client_token.key,
            escrow.key,
            client.key,
            &[],
            deposit,
        )?,
        &[client_token.clone(), escrow.clone(), client.clone()],
    )?;

    node_state.serialize(&mut &mut node.try_borrow_mut_data()?[..])?;

    let state = Session {
        account_type: ACCOUNT_TYPE_SESSION,
        client: *client.key,
        node: *node.key,
        session_id,
        deposit,
        price_per_mb: node_state.price_per_mb,
        opened_at: Clock::get()?.unix_timestamp,
        bump: session_bump,
        escrow_bump,
        _reserved: [0; 32],
    };
    state.serialize(&mut &mut session.try_borrow_mut_data()?[..])?;
    Ok(())
}

/// Validate and load a Node account: owner, discriminator, then the key
/// re-derived from the stored operator and bump.
fn load_node(program_id: &Pubkey, node: &AccountInfo) -> Result<Node, ProgramError> {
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
