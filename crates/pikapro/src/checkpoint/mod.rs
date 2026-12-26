//! Versioned battle checkpoints: save a complete [`Battle`] to bytes and
//! restore it in another process without replaying the game.
//!
//! A checkpoint holds everything play depends on: the format, the complete
//! [`BattleState`](crate::BattleState) (both sides' hidden information
//! included), the RNG state, pending requests and choices already submitted,
//! the mid-turn action and faint queues, named outcomes and their report and
//! recording state, and the event log (including whether logging is enabled).
//!
//! # Compatibility
//!
//! A checkpoint is accepted only by the same checkpoint format version
//! ([`CHECKPOINT_FORMAT_VERSION`]), the same engine version
//! (`CARGO_PKG_VERSION`), the same rules version ([`CHECKPOINT_RULES_VERSION`])
//! and the same game data (checked by a fingerprint of the Gen 9 and Champions
//! dex tables, the type chart, natures and regulation tables). A rules change made without bumping the
//! crate version or [`CHECKPOINT_RULES_VERSION`] is not detected.
//!
//! # Security
//!
//! Checkpoints are plain data with a CRC-32 checksum and bounds and
//! consistency checks; decoding untrusted bytes does not panic, run code or
//! allocate unbounded memory. The consistency checks are not exhaustive:
//! bytes altered on purpose, with the checksum corrected, that pass them
//! could still make the engine panic later in play.
//!
//! # Custom formats
//!
//! A [`Format`](crate::Format) with its own id, dex or list of banned trapping
//! abilities, one that changes a preset's mechanics, game type or stat system,
//! or one whose team preview brings fewer Pokémon than are active, can be
//! saved but not restored. So can a battle given an outcome name whose
//! position has a slot of 6 or more.
//!
//! Checkpoints contain both sides' full hidden
//! information (unrevealed sets, bench HP/PP, RNG state).

use core::fmt;

use crate::battle::Battle;

pub(crate) mod codec;
mod event;
mod state;

/// Wire format version of checkpoints produced and accepted by this build.
pub const CHECKPOINT_FORMAT_VERSION: u16 = 1;

/// Mechanics/rules version checked alongside the crate version. Raise this
/// whenever a mechanics or rules change alters battle behaviour without a new
/// crate version.
pub const CHECKPOINT_RULES_VERSION: u16 = 1;

/// Checkpoint payload kind for a core [`Battle`].
#[doc(hidden)]
pub const KIND_BATTLE: u8 = 1;

/// Checkpoint payload kind for a Python `pikapro.Battle` (with wrapper state).
#[doc(hidden)]
pub const KIND_PYTHON_GAME: u8 = 2;

/// Why [`Battle::from_checkpoint`] refused a byte slice.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CheckpointError {
    /// The bytes do not start with a valid checkpoint header (or are for a
    /// different checkpoint kind).
    NotACheckpoint,
    /// The checkpoint uses a different wire format version.
    UnsupportedVersion {
        /// Version found in the checkpoint.
        found: u16,
        /// Version this build reads and writes.
        expected: u16,
    },
    /// The checkpoint was written by another engine version, rules version or
    /// game data table.
    IncompatibleBuild {
        /// Which build metadata field differed.
        detail: String,
    },
    /// The checksum failed or trailing bytes were present.
    Corrupted,
    /// The data ended before the checkpoint was complete.
    Truncated,
    /// The checksum matched, but the decoded payload broke a format or battle
    /// invariant.
    InvalidData(&'static str),
}

impl fmt::Display for CheckpointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CheckpointError::NotACheckpoint => f.write_str("not a pikapro battle checkpoint"),
            CheckpointError::UnsupportedVersion { found, expected } => {
                write!(f, "unsupported checkpoint format version {found} (expected {expected})")
            }
            CheckpointError::IncompatibleBuild { detail } => {
                write!(f, "incompatible checkpoint build: {detail}")
            }
            CheckpointError::Corrupted => f.write_str("corrupted checkpoint data (checksum mismatch)"),
            CheckpointError::Truncated => f.write_str("truncated checkpoint data"),
            CheckpointError::InvalidData(msg) => write!(f, "invalid checkpoint data: {msg}"),
        }
    }
}

impl std::error::Error for CheckpointError {}

/// A 64-bit fingerprint of the compiled game data (Gen 9 and Champions dexes,
/// type chart, natures and regulations). Checkpoints embed this so a build with changed game data
/// refuses older checkpoints.
pub fn data_fingerprint() -> u64 {
    codec::data_fingerprint()
}

/// Encodes `battle` and optional wrapper `extra` bytes into a versioned,
/// checksummed checkpoint envelope with payload `kind`.
#[doc(hidden)]
pub fn save_envelope(kind: u8, battle: &Battle, extra: &[u8]) -> Vec<u8> {
    let mut enc = codec::Encoder::with_capacity(6144 + extra.len());
    state::encode_battle(&mut enc, battle);
    if !extra.is_empty() {
        enc.write_bytes(extra);
    }
    codec::write_framed(kind, enc.into_bytes())
}

/// Validates and decodes a checkpoint envelope of payload `kind`, returning
/// the restored [`Battle`] and any trailing wrapper bytes.
#[doc(hidden)]
pub fn load_envelope(kind: u8, data: &[u8]) -> Result<(Battle, &[u8]), CheckpointError> {
    let payload = codec::read_framed(kind, data)?;
    let mut dec = codec::Decoder::new(payload);
    let battle = state::decode_battle(&mut dec)?;
    Ok((battle, dec.remaining_slice()))
}

impl Battle {
    /// Saves the complete battle to a versioned byte checkpoint.
    ///
    /// Restoring the bytes with [`Battle::from_checkpoint`] (in this process
    /// or another running the same engine version and game data) yields an
    /// identical playable battle without replaying from the start. Saving does
    /// not mutate the battle.
    pub fn checkpoint(&self) -> Vec<u8> {
        save_envelope(KIND_BATTLE, self, &[])
    }

    /// Restores a battle saved by [`Battle::checkpoint`].
    ///
    /// # Errors
    ///
    /// Returns a [`CheckpointError`] if the bytes are not a checkpoint, use
    /// another format version, come from another engine version or game data,
    /// are cut off or damaged, or violate battle invariants.
    pub fn from_checkpoint(data: &[u8]) -> Result<Battle, CheckpointError> {
        let (battle, rest) = load_envelope(KIND_BATTLE, data)?;
        if !rest.is_empty() {
            return Err(CheckpointError::InvalidData("unexpected trailing bytes in battle checkpoint"));
        }
        Ok(battle)
    }
}
