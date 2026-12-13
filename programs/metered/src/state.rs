use borsh::{BorshDeserialize, BorshSerialize};
use solana_program::pubkey::Pubkey;

pub const CONFIG_SEED: &[u8] = b"config";
pub const NODE_SEED: &[u8] = b"node";
pub const STAKE_VAULT_SEED: &[u8] = b"stake_vault";

pub const ACCOUNT_TYPE_CONFIG: u8 = 1;
pub const ACCOUNT_TYPE_NODE: u8 = 2;

/// Global settings, PDA `["config"]`.
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone, PartialEq)]
pub struct Config {
    pub account_type: u8,
    pub admin: Pubkey,
    pub usdc_mint: Pubkey,
    pub treasury: Pubkey,
    pub min_stake: u64,
    pub slash_bps: u16,
    pub challengers: [Pubkey; 3],
    pub bump: u8,
    pub _reserved: [u8; 64],
}

impl Config {
    /// 1 + 32 + 32 + 32 + 8 + 2 + 96 + 1 + 64
    pub const LEN: usize = 268;
}

/// A registered node operator, PDA `["node", operator]`.
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone, PartialEq)]
pub struct Node {
    pub account_type: u8,
    pub operator: Pubkey,
    pub stake_amount: u64,
    pub active_sessions: u32,
    pub reputation: u32,
    pub slashed_total: u64,
    pub price_per_mb: u64,
    pub bump: u8,
    pub vault_bump: u8,
    pub _reserved: [u8; 64],
}

impl Node {
    /// 1 + 32 + 8 + 4 + 4 + 8 + 8 + 1 + 1 + 64
    pub const LEN: usize = 131;
}
