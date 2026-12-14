use borsh::{BorshDeserialize, BorshSerialize};
use solana_program::{
    instruction::{AccountMeta, Instruction},
    pubkey::Pubkey,
};

use crate::state::{CONFIG_SEED, ESCROW_SEED, NODE_SEED, SESSION_SEED, STAKE_VAULT_SEED};

/// Instruction data is `borsh::to_vec(&MeteredInstruction)`: a 1-byte tag
/// (the variant index) followed by the Borsh payload.
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone, PartialEq)]
pub enum MeteredInstruction {
    /// Tag 0. Accounts: see `docs/program-spec.md` (init_config accounts).
    InitConfig {
        min_stake: u64,
        slash_bps: u16,
        challengers: [Pubkey; 3],
    },
    /// Tag 1. Accounts: see `docs/program-spec.md` (register_node accounts).
    RegisterNode {
        stake_amount: u64,
        price_per_mb: u64,
    },
    /// Tag 2. Accounts: see `docs/program-spec.md` (open_session accounts).
    OpenSession { session_id: u64, deposit: u64 },
    /// Tag 3. Accounts: see `docs/program-spec.md` (settle_session accounts).
    /// Must be preceded by the Ed25519 receipt instruction unless
    /// `cumulative_bytes == 0`.
    SettleSession { cumulative_bytes: u64 },
    /// Tag 4. Accounts: see `docs/program-spec.md` (deregister_node accounts).
    DeregisterNode,
}

pub fn config_address(program_id: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[CONFIG_SEED], program_id)
}

pub fn node_address(program_id: &Pubkey, operator: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[NODE_SEED, operator.as_ref()], program_id)
}

pub fn stake_vault_address(program_id: &Pubkey, node: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[STAKE_VAULT_SEED, node.as_ref()], program_id)
}

pub fn session_address(
    program_id: &Pubkey,
    client: &Pubkey,
    node: &Pubkey,
    session_id: u64,
) -> (Pubkey, u8) {
    Pubkey::find_program_address(
        &[
            SESSION_SEED,
            client.as_ref(),
            node.as_ref(),
            &session_id.to_le_bytes(),
        ],
        program_id,
    )
}

pub fn escrow_address(program_id: &Pubkey, session: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[ESCROW_SEED, session.as_ref()], program_id)
}

/// Client-side builder for `init_config`.
#[allow(clippy::too_many_arguments)]
pub fn init_config(
    program_id: &Pubkey,
    admin: &Pubkey,
    payer: &Pubkey,
    usdc_mint: &Pubkey,
    treasury: &Pubkey,
    min_stake: u64,
    slash_bps: u16,
    challengers: [Pubkey; 3],
) -> Instruction {
    let (config, _) = config_address(program_id);
    let data = MeteredInstruction::InitConfig {
        min_stake,
        slash_bps,
        challengers,
    };
    Instruction::new_with_borsh(
        *program_id,
        &data,
        vec![
            AccountMeta::new_readonly(*admin, true),
            AccountMeta::new(*payer, true),
            AccountMeta::new(config, false),
            AccountMeta::new_readonly(*usdc_mint, false),
            AccountMeta::new_readonly(*treasury, false),
            AccountMeta::new_readonly(spl_token_interface::id(), false),
            AccountMeta::new_readonly(solana_system_interface::program::id(), false),
        ],
    )
}

/// Client-side builder for `register_node`. `operator_token` is the
/// operator's USDC token account the stake comes from.
pub fn register_node(
    program_id: &Pubkey,
    operator: &Pubkey,
    operator_token: &Pubkey,
    usdc_mint: &Pubkey,
    stake_amount: u64,
    price_per_mb: u64,
) -> Instruction {
    let (config, _) = config_address(program_id);
    let (node, _) = node_address(program_id, operator);
    let (stake_vault, _) = stake_vault_address(program_id, &node);
    Instruction::new_with_borsh(
        *program_id,
        &MeteredInstruction::RegisterNode {
            stake_amount,
            price_per_mb,
        },
        vec![
            AccountMeta::new(*operator, true),
            AccountMeta::new_readonly(config, false),
            AccountMeta::new(node, false),
            AccountMeta::new(stake_vault, false),
            AccountMeta::new(*operator_token, false),
            AccountMeta::new_readonly(*usdc_mint, false),
            AccountMeta::new_readonly(spl_token_interface::id(), false),
            AccountMeta::new_readonly(solana_system_interface::program::id(), false),
        ],
    )
}

/// Client-side builder for `open_session`. `node` is the Node PDA and
/// `client_token` the client's USDC token account the deposit comes from.
pub fn open_session(
    program_id: &Pubkey,
    client: &Pubkey,
    node: &Pubkey,
    client_token: &Pubkey,
    usdc_mint: &Pubkey,
    session_id: u64,
    deposit: u64,
) -> Instruction {
    let (config, _) = config_address(program_id);
    let (session, _) = session_address(program_id, client, node, session_id);
    let (escrow, _) = escrow_address(program_id, &session);
    Instruction::new_with_borsh(
        *program_id,
        &MeteredInstruction::OpenSession {
            session_id,
            deposit,
        },
        vec![
            AccountMeta::new(*client, true),
            AccountMeta::new_readonly(config, false),
            AccountMeta::new(*node, false),
            AccountMeta::new(session, false),
            AccountMeta::new(escrow, false),
            AccountMeta::new(*client_token, false),
            AccountMeta::new_readonly(*usdc_mint, false),
            AccountMeta::new_readonly(spl_token_interface::id(), false),
            AccountMeta::new_readonly(solana_system_interface::program::id(), false),
        ],
    )
}

/// Client-side builder for `settle_session`. `operator_token` receives the
/// payment; `client_token` (owned by `client`) receives the refund. For
/// `cumulative_bytes > 0`, put the Ed25519 receipt instruction immediately
/// before this one in the same transaction.
#[allow(clippy::too_many_arguments)]
pub fn settle_session(
    program_id: &Pubkey,
    operator: &Pubkey,
    node: &Pubkey,
    session: &Pubkey,
    operator_token: &Pubkey,
    client_token: &Pubkey,
    client: &Pubkey,
    cumulative_bytes: u64,
) -> Instruction {
    let (config, _) = config_address(program_id);
    let (escrow, _) = escrow_address(program_id, session);
    Instruction::new_with_borsh(
        *program_id,
        &MeteredInstruction::SettleSession { cumulative_bytes },
        vec![
            AccountMeta::new_readonly(*operator, true),
            AccountMeta::new_readonly(config, false),
            AccountMeta::new(*node, false),
            AccountMeta::new(*session, false),
            AccountMeta::new(escrow, false),
            AccountMeta::new(*operator_token, false),
            AccountMeta::new(*client_token, false),
            AccountMeta::new(*client, false),
            AccountMeta::new_readonly(solana_sdk_ids::sysvar::instructions::id(), false),
            AccountMeta::new_readonly(spl_token_interface::id(), false),
        ],
    )
}

/// Client-side builder for `deregister_node`. `operator_token` receives the
/// stake.
pub fn deregister_node(
    program_id: &Pubkey,
    operator: &Pubkey,
    operator_token: &Pubkey,
) -> Instruction {
    let (config, _) = config_address(program_id);
    let (node, _) = node_address(program_id, operator);
    let (stake_vault, _) = stake_vault_address(program_id, &node);
    Instruction::new_with_borsh(
        *program_id,
        &MeteredInstruction::DeregisterNode,
        vec![
            AccountMeta::new(*operator, true),
            AccountMeta::new_readonly(config, false),
            AccountMeta::new(node, false),
            AccountMeta::new(stake_vault, false),
            AccountMeta::new(*operator_token, false),
            AccountMeta::new_readonly(spl_token_interface::id(), false),
        ],
    )
}
