use solana_program::program_error::ProgramError;

/// Program errors. Codes are the variant index, in the order listed in
/// `docs/program-spec.md`. Only append new variants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum MeteredError {
    InvalidAccountType = 0,
    InvalidPda = 1,
    InvalidOwner = 2,
    InvalidMint = 3,
    MissingSigner = 4,
    StakeTooLow = 5,
    NodeHasActiveSessions = 6,
    MissingEd25519Ix = 7,
    InvalidEd25519Ix = 8,
    ReceiptSignerMismatch = 9,
    ReceiptMessageMismatch = 10,
    MathOverflow = 11,
    AlreadyInitialized = 12,
    InvalidArgument = 13,
    InvalidProgramId = 14,
    AccountMismatch = 15,
    NodeDeregistered = 16,
}

impl From<MeteredError> for ProgramError {
    fn from(e: MeteredError) -> Self {
        ProgramError::Custom(e as u32)
    }
}
