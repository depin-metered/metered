//! Receipt verification through the Ed25519 program, by instruction
//! introspection. See `docs/program-spec.md` (settle_session: ed25519
//! introspection checks).

use solana_instructions_sysvar::{load_current_index_checked, load_instruction_at_checked};
use solana_program::{account_info::AccountInfo, entrypoint::ProgramResult, pubkey::Pubkey};

use crate::error::MeteredError;

pub const RECEIPT_DOMAIN: &[u8; 16] = b"METERED_RCPT_V1\0";
pub const RECEIPT_LEN: usize = 96;

/// Ed25519 instruction data: 2-byte header, then one 14-byte offsets entry
/// per signature.
const HEADER_LEN: usize = 2;
const OFFSETS_LEN: usize = 14;
const PUBKEY_LEN: usize = 32;
/// Instruction index meaning "the data is in this same instruction".
const SAME_IX: u16 = u16::MAX;

/// The 96-byte message the client signs: domain (16) | program id (32) |
/// session (32) | session nonce (u64 LE) | cumulative bytes (u64 LE).
pub fn receipt_message(
    program_id: &Pubkey,
    session: &Pubkey,
    nonce: u64,
    cumulative_bytes: u64,
) -> [u8; RECEIPT_LEN] {
    let mut m = [0u8; RECEIPT_LEN];
    m[..16].copy_from_slice(RECEIPT_DOMAIN);
    m[16..48].copy_from_slice(program_id.as_ref());
    m[48..80].copy_from_slice(session.as_ref());
    m[80..88].copy_from_slice(&nonce.to_le_bytes());
    m[88..96].copy_from_slice(&cumulative_bytes.to_le_bytes());
    m
}

fn read_u16(data: &[u8], at: usize) -> Result<u16, MeteredError> {
    let end = at.checked_add(2).ok_or(MeteredError::InvalidEd25519Ix)?;
    let b = data.get(at..end).ok_or(MeteredError::InvalidEd25519Ix)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn slice(data: &[u8], offset: u16, len: usize) -> Result<&[u8], MeteredError> {
    let start = offset as usize;
    let end = start
        .checked_add(len)
        .ok_or(MeteredError::InvalidEd25519Ix)?;
    data.get(start..end).ok_or(MeteredError::InvalidEd25519Ix)
}

/// Check that the instruction just before this one is an Ed25519 program
/// instruction verifying exactly one signature by `client` over the receipt
/// for (`program_id`, `session`, `nonce`, `cumulative_bytes`), with all its data
/// inside that same instruction.
pub fn verify_receipt(
    instructions_sysvar: &AccountInfo,
    program_id: &Pubkey,
    session: &Pubkey,
    client: &Pubkey,
    nonce: u64,
    cumulative_bytes: u64,
) -> ProgramResult {
    let current = load_current_index_checked(instructions_sysvar)?;
    if current == 0 {
        return Err(MeteredError::MissingEd25519Ix.into());
    }
    let ix = load_instruction_at_checked(usize::from(current - 1), instructions_sysvar)?;
    if ix.program_id != solana_sdk_ids::ed25519_program::id() {
        return Err(MeteredError::MissingEd25519Ix.into());
    }
    let data = &ix.data;
    if data.len() < HEADER_LEN + OFFSETS_LEN || data[0] != 1 {
        return Err(MeteredError::InvalidEd25519Ix.into());
    }
    let o = HEADER_LEN;
    let sig_ix = read_u16(data, o + 2)?;
    let pubkey_offset = read_u16(data, o + 4)?;
    let pubkey_ix = read_u16(data, o + 6)?;
    let msg_offset = read_u16(data, o + 8)?;
    let msg_size = read_u16(data, o + 10)?;
    let msg_ix = read_u16(data, o + 12)?;
    if sig_ix != SAME_IX || pubkey_ix != SAME_IX || msg_ix != SAME_IX {
        return Err(MeteredError::InvalidEd25519Ix.into());
    }

    let signer = slice(data, pubkey_offset, PUBKEY_LEN)?;
    if signer != client.as_ref() {
        return Err(MeteredError::ReceiptSignerMismatch.into());
    }
    if usize::from(msg_size) != RECEIPT_LEN {
        return Err(MeteredError::ReceiptMessageMismatch.into());
    }
    let message = slice(data, msg_offset, RECEIPT_LEN)?;
    if message != receipt_message(program_id, session, nonce, cumulative_bytes) {
        return Err(MeteredError::ReceiptMessageMismatch.into());
    }
    Ok(())
}
