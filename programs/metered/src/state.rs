use borsh::{BorshDeserialize, BorshSerialize};
use solana_program::pubkey::Pubkey;

pub const CONFIG_SEED: &[u8] = b"config";
pub const NODE_SEED: &[u8] = b"node";
pub const STAKE_VAULT_SEED: &[u8] = b"stake_vault";
pub const SESSION_SEED: &[u8] = b"session";
pub const ESCROW_SEED: &[u8] = b"escrow";

pub const ACCOUNT_TYPE_CONFIG: u8 = 1;
pub const ACCOUNT_TYPE_NODE: u8 = 2;
pub const ACCOUNT_TYPE_SESSION: u8 = 3;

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
    /// Sessions ever opened on this node; the next session's `nonce`.
    pub sessions_opened: u64,
    /// Tombstone flag set by `deregister_node`. The account is never closed,
    /// so `sessions_opened` survives re-registration.
    pub deregistered: bool,
    pub _reserved: [u8; 55],
}

impl Node {
    /// 1 + 32 + 8 + 4 + 4 + 8 + 8 + 1 + 1 + 8 + 1 + 55
    pub const LEN: usize = 131;
}

/// A paid session between a client and a node,
/// PDA `["session", client, node, session_id_le_bytes]`.
#[derive(BorshSerialize, BorshDeserialize, Debug, Clone, PartialEq)]
pub struct Session {
    pub account_type: u8,
    pub client: Pubkey,
    pub node: Pubkey,
    pub session_id: u64,
    pub deposit: u64,
    pub price_per_mb: u64,
    pub opened_at: i64,
    pub bump: u8,
    pub escrow_bump: u8,
    /// `node.sessions_opened` at open time. Signed into every receipt so a
    /// receipt from an earlier opening of the same PDA cannot be replayed.
    pub nonce: u64,
    pub _reserved: [u8; 24],
}

impl Session {
    /// 1 + 32 + 32 + 8 + 8 + 8 + 8 + 1 + 1 + 8 + 24
    pub const LEN: usize = 131;
}
