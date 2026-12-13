use borsh::{BorshDeserialize, BorshSerialize};
use solana_program::{
    instruction::{AccountMeta, Instruction},
    pubkey::Pubkey,
};

use crate::state::{CONFIG_SEED, NODE_SEED, STAKE_VAULT_SEED};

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
