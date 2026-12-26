//! Low-level binary codec, framing, CRC-32 checksum and game-data fingerprint.

use std::sync::OnceLock;

use pikapro_data::{Dex, GenderRule, MoveCategory, MoveTarget, Nonstandard, Regulation, StatusId, TeraType};

use super::{CHECKPOINT_FORMAT_VERSION, CHECKPOINT_RULES_VERSION, CheckpointError};

/// 4-byte magic prefix for all pikapro checkpoints.
pub(crate) const MAGIC: &[u8; 4] = b"PKPC";

/// Fixed framing prefix: magic(4) + kind(1) + format_version(2) + body_len(4).
const PREFIX_LEN: usize = 4 + 1 + 2 + 4;
/// Trailing CRC-32 length.
const CHECKSUM_LEN: usize = 4;

/// The most elements a decoder reserves room for before it has read them.
const MAX_PREALLOC: usize = 4096;

/// How much to reserve for a list that says it has `len` elements: a longer
/// one grows as its elements decode.
pub(crate) fn prealloc(len: usize) -> usize {
    len.min(MAX_PREALLOC)
}

// ---------------------------------------------------------------------------
// CRC-32 (IEEE 802.3, polynomial 0xEDB8_8320).

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            if c & 1 != 0 {
                c = 0xEDB8_8320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// IEEE 802.3 CRC-32.
pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc = CRC32_TABLE[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

// ---------------------------------------------------------------------------
// Framing:
//   [0..4]   magic "PKPC"
//   [4]      kind (1 = Battle, 2 = Python Game)
//   [5..7]   format_version (u16 LE)
//   [7..11]  body_len (u32 LE) — length of build_header + payload
//   [11..11+body_len]  body:
//       rules_version (u16 LE)
//       engine_version (len-prefixed UTF-8)
//       data_fingerprint (u64 LE)
//       payload (raw bytes)
//   [11+body_len..15+body_len]  crc32 (u32 LE) over everything before it

pub(crate) fn write_framed(kind: u8, payload: Vec<u8>) -> Vec<u8> {
    let version = env!("CARGO_PKG_VERSION").as_bytes();
    let header_body_len = 2 + 2 + version.len() + 8;
    let body_len = header_body_len + payload.len();
    let mut out = Vec::with_capacity(PREFIX_LEN + body_len + CHECKSUM_LEN);
    out.extend_from_slice(MAGIC);
    out.push(kind);
    out.extend_from_slice(&CHECKPOINT_FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(&(body_len as u32).to_le_bytes());
    out.extend_from_slice(&CHECKPOINT_RULES_VERSION.to_le_bytes());
    out.extend_from_slice(&(version.len() as u16).to_le_bytes());
    out.extend_from_slice(version);
    out.extend_from_slice(&data_fingerprint().to_le_bytes());
    out.extend_from_slice(&payload);
    let sum = crc32(&out);
    out.extend_from_slice(&sum.to_le_bytes());
    out
}

pub(crate) fn read_framed(expected_kind: u8, data: &[u8]) -> Result<&[u8], CheckpointError> {
    if data.is_empty() {
        return Err(CheckpointError::NotACheckpoint);
    }
    if data.len() < MAGIC.len() {
        if MAGIC.starts_with(data) {
            return Err(CheckpointError::Truncated);
        }
        return Err(CheckpointError::NotACheckpoint);
    }
    if &data[..4] != MAGIC {
        return Err(CheckpointError::NotACheckpoint);
    }
    if data.len() < 5 {
        return Err(CheckpointError::Truncated);
    }
    let kind = data[4];
    if kind != expected_kind {
        return Err(CheckpointError::NotACheckpoint);
    }
    if data.len() < 7 {
        return Err(CheckpointError::Truncated);
    }
    let version = u16::from_le_bytes([data[5], data[6]]);
    if version != CHECKPOINT_FORMAT_VERSION {
        return Err(CheckpointError::UnsupportedVersion { found: version, expected: CHECKPOINT_FORMAT_VERSION });
    }
    if data.len() < PREFIX_LEN + CHECKSUM_LEN {
        return Err(CheckpointError::Truncated);
    }
    let body_len = u32::from_le_bytes([data[7], data[8], data[9], data[10]]) as usize;
    let total = PREFIX_LEN.checked_add(body_len).and_then(|n| n.checked_add(CHECKSUM_LEN));
    let Some(total) = total else {
        return Err(CheckpointError::Corrupted);
    };
    if data.len() < total {
        return Err(CheckpointError::Truncated);
    }
    if data.len() > total {
        return Err(CheckpointError::Corrupted);
    }
    let stored_crc = u32::from_le_bytes([data[total - 4], data[total - 3], data[total - 2], data[total - 1]]);
    let computed_crc = crc32(&data[..total - 4]);
    if stored_crc != computed_crc {
        return Err(CheckpointError::Corrupted);
    }

    let body = &data[PREFIX_LEN..PREFIX_LEN + body_len];
    let mut dec = Decoder::new(body);
    let rules_version = dec.read_u16()?;
    let ver_len = dec.read_u16()? as usize;
    let ver_bytes = dec.read_exact(ver_len)?;
    let engine_version = core::str::from_utf8(ver_bytes)
        .map_err(|_| CheckpointError::InvalidData("non-UTF-8 engine version in header"))?;
    let fp = dec.read_u64()?;

    let expected_engine = env!("CARGO_PKG_VERSION");
    if engine_version != expected_engine {
        return Err(CheckpointError::IncompatibleBuild {
            detail: format!("engine version {engine_version:?} != {expected_engine:?}"),
        });
    }
    if rules_version != CHECKPOINT_RULES_VERSION {
        return Err(CheckpointError::IncompatibleBuild {
            detail: format!("rules version {rules_version} != {CHECKPOINT_RULES_VERSION}"),
        });
    }
    let expected_fp = data_fingerprint();
    if fp != expected_fp {
        return Err(CheckpointError::IncompatibleBuild {
            detail: format!("game data fingerprint {fp:#018x} != {expected_fp:#018x}"),
        });
    }

    Ok(dec.remaining_slice())
}

// ---------------------------------------------------------------------------
// Encoder and Decoder.

pub(crate) struct Encoder {
    buf: Vec<u8>,
}

impl Encoder {
    pub(crate) fn with_capacity(cap: usize) -> Encoder {
        Encoder { buf: Vec::with_capacity(cap) }
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    #[inline]
    pub(crate) fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    #[inline]
    pub(crate) fn write_i8(&mut self, v: i8) {
        self.buf.push(v as u8);
    }

    #[inline]
    pub(crate) fn write_bool(&mut self, v: bool) {
        self.buf.push(u8::from(v));
    }

    #[inline]
    pub(crate) fn write_u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub(crate) fn write_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub(crate) fn write_i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub(crate) fn write_u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub(crate) fn write_u128(&mut self, v: u128) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub(crate) fn write_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Unsigned LEB128 varint (for lengths and counts).
    #[inline]
    pub(crate) fn write_var_u32(&mut self, mut v: u32) {
        while v >= 0x80 {
            self.buf.push((v as u8) | 0x80);
            v >>= 7;
        }
        self.buf.push(v as u8);
    }

    #[inline]
    pub(crate) fn write_str(&mut self, s: &str) {
        self.write_var_u32(s.len() as u32);
        self.buf.extend_from_slice(s.as_bytes());
    }

    #[inline]
    pub(crate) fn write_opt<T>(&mut self, opt: Option<T>, f: impl FnOnce(&mut Self, T)) {
        match opt {
            None => self.write_u8(0),
            Some(v) => {
                self.write_u8(1);
                f(self, v);
            }
        }
    }
}

pub(crate) struct Decoder<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Decoder<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Decoder<'a> {
        Decoder { buf, pos: 0 }
    }

    #[inline]
    pub(crate) fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    #[inline]
    pub(crate) fn remaining_slice(&self) -> &'a [u8] {
        &self.buf[self.pos..]
    }

    #[inline]
    pub(crate) fn read_exact(&mut self, n: usize) -> Result<&'a [u8], CheckpointError> {
        let end = self.pos.checked_add(n).ok_or(CheckpointError::Truncated)?;
        if end > self.buf.len() {
            return Err(CheckpointError::Truncated);
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    #[inline]
    pub(crate) fn read_u8(&mut self) -> Result<u8, CheckpointError> {
        Ok(self.read_exact(1)?[0])
    }

    #[inline]
    pub(crate) fn read_i8(&mut self) -> Result<i8, CheckpointError> {
        Ok(self.read_u8()? as i8)
    }

    #[inline]
    pub(crate) fn read_bool(&mut self) -> Result<bool, CheckpointError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(CheckpointError::InvalidData("invalid boolean tag")),
        }
    }

    #[inline]
    pub(crate) fn read_u16(&mut self) -> Result<u16, CheckpointError> {
        let b = self.read_exact(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    #[inline]
    pub(crate) fn read_u32(&mut self) -> Result<u32, CheckpointError> {
        let b = self.read_exact(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    #[inline]
    pub(crate) fn read_i32(&mut self) -> Result<i32, CheckpointError> {
        let b = self.read_exact(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    #[inline]
    pub(crate) fn read_u64(&mut self) -> Result<u64, CheckpointError> {
        let b = self.read_exact(8)?;
        Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    #[inline]
    pub(crate) fn read_u128(&mut self) -> Result<u128, CheckpointError> {
        let b = self.read_exact(16)?;
        let mut arr = [0u8; 16];
        arr.copy_from_slice(b);
        Ok(u128::from_le_bytes(arr))
    }

    #[inline]
    pub(crate) fn read_var_u32(&mut self) -> Result<u32, CheckpointError> {
        let mut out = 0u32;
        let mut shift = 0u32;
        for _ in 0..5 {
            let b = self.read_u8()?;
            if shift == 28 && b >= 0x10 {
                return Err(CheckpointError::InvalidData("varint overflow"));
            }
            out |= u32::from(b & 0x7F) << shift;
            if b & 0x80 == 0 {
                return Ok(out);
            }
            shift += 7;
        }
        Err(CheckpointError::InvalidData("varint too long"))
    }

    /// A string of any length the input holds: nothing is allocated for it,
    /// so the input is its only bound.
    #[inline]
    pub(crate) fn read_str(&mut self) -> Result<&'a str, CheckpointError> {
        let len = self.read_var_u32()? as usize;
        let bytes = self.read_exact(len)?;
        core::str::from_utf8(bytes).map_err(|_| CheckpointError::InvalidData("invalid UTF-8 string"))
    }

    #[inline]
    pub(crate) fn read_opt<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, CheckpointError>,
    ) -> Result<Option<T>, CheckpointError> {
        match self.read_u8()? {
            0 => Ok(None),
            1 => Ok(Some(f(self)?)),
            _ => Err(CheckpointError::InvalidData("invalid option tag")),
        }
    }
}

// ---------------------------------------------------------------------------
// Game data fingerprint (FNV-1a 64-bit over Gen 9 + Champions dexes & regs).

struct Fnv64(u64);

impl Fnv64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    fn new() -> Fnv64 {
        Fnv64(Self::OFFSET)
    }

    #[inline]
    fn bytes(&mut self, data: &[u8]) {
        for &b in data {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    #[inline]
    fn u8(&mut self, v: u8) {
        self.bytes(&[v]);
    }

    #[inline]
    fn u16(&mut self, v: u16) {
        self.bytes(&v.to_le_bytes());
    }

    #[inline]
    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }

    #[inline]
    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }

    #[inline]
    fn u128(&mut self, v: u128) {
        self.bytes(&v.to_le_bytes());
    }

    #[inline]
    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.bytes(s.as_bytes());
    }
}

fn hash_nonstandard(h: &mut Fnv64, ns: Option<Nonstandard>) {
    h.u8(match ns {
        None => 0,
        Some(Nonstandard::Past) => 1,
        Some(Nonstandard::Future) => 2,
        Some(Nonstandard::Unobtainable) => 3,
    });
}

fn hash_status_id(h: &mut Fnv64, s: Option<StatusId>) {
    h.u8(match s {
        None => 0,
        Some(StatusId::Burn) => 1,
        Some(StatusId::Paralysis) => 2,
        Some(StatusId::Sleep) => 3,
        Some(StatusId::Freeze) => 4,
        Some(StatusId::Poison) => 5,
        Some(StatusId::Toxic) => 6,
    });
}

fn hash_boosts(h: &mut Fnv64, b: Option<pikapro_data::StatBoosts>) {
    match b {
        None => h.u8(0),
        Some(b) => {
            h.u8(1);
            for s in b.stages {
                h.u8(s as u8);
            }
            for o in b.order {
                h.u8(o as u8);
            }
        }
    }
}

fn hash_dex(h: &mut Fnv64, dex: &Dex) {
    h.str(dex.name);
    h.u32(dex.species.len() as u32);
    for sp in dex.species {
        h.str(sp.name);
        h.u16(sp.num as u16);
        h.u8(sp.types.primary as u8);
        h.u8(sp.types.secondary.map_or(255, |t| t as u8));
        h.bytes(&sp.base_stats.0);
        h.u16(sp.abilities.primary.0);
        h.u16(sp.abilities.secondary.map_or(u16::MAX, |a| a.0));
        h.u16(sp.abilities.hidden.map_or(u16::MAX, |a| a.0));
        h.u16(sp.abilities.special.map_or(u16::MAX, |a| a.0));
        h.u16(sp.weight_hg);
        match sp.gender {
            GenderRule::Male => h.u8(0),
            GenderRule::Female => h.u8(1),
            GenderRule::Genderless => h.u8(2),
            GenderRule::Ratio { male_per_mille } => {
                h.u8(3);
                h.u16(male_per_mille);
            }
        }
        h.u16(sp.base_species.0);
        h.str(sp.forme);
        h.u32(sp.required_items.len() as u32);
        for item in sp.required_items {
            h.u16(item.0);
        }
        h.u8(u8::from(sp.battle_only));
        h.u8(match sp.required_tera_type {
            None => 0,
            Some(TeraType::Type(t)) => 1 + t as u8,
            Some(TeraType::Stellar) => 255,
        });
        h.u16(sp.max_hp.unwrap_or(0));
        h.u8(u8::from(sp.nfe) | (u8::from(sp.paradox) << 1));
        hash_nonstandard(h, sp.nonstandard);
    }

    h.u32(dex.moves.len() as u32);
    for mv in dex.moves {
        h.str(mv.name);
        h.u16(mv.num as u16);
        h.u8(mv.ty as u8);
        h.u8(match mv.category {
            MoveCategory::Physical => 0,
            MoveCategory::Special => 1,
            MoveCategory::Status => 2,
        });
        h.u8(mv.base_power);
        h.u8(mv.pp);
        h.u8(match mv.target {
            MoveTarget::Normal => 0,
            MoveTarget::AdjacentFoe => 1,
            MoveTarget::AdjacentAlly => 2,
            MoveTarget::AdjacentAllyOrSelf => 3,
            MoveTarget::Any => 4,
            MoveTarget::AllAdjacentFoes => 5,
            MoveTarget::AllAdjacent => 6,
            MoveTarget::User => 7,
            MoveTarget::Allies => 8,
            MoveTarget::AllySide => 9,
            MoveTarget::FoeSide => 10,
            MoveTarget::All => 11,
            MoveTarget::RandomNormal => 12,
            MoveTarget::AllyTeam => 13,
            MoveTarget::Scripted => 14,
        });
        h.u8(mv.accuracy.unwrap_or(255));
        h.u8(mv.priority as u8);
        h.u64(mv.flags.0);
        h.u8(mv.crit_ratio);
        match mv.multihit {
            None => h.u8(0),
            Some((a, b)) => {
                h.u8(1);
                h.u8(a);
                h.u8(b);
            }
        }
        for frac in [mv.drain, mv.recoil, mv.heal] {
            match frac {
                None => h.u8(0),
                Some(f) => {
                    h.u8(1);
                    h.u8(f.numerator);
                    h.u8(f.denominator);
                }
            }
        }
        hash_status_id(h, mv.status);
        h.str(mv.volatile_status.unwrap_or(""));
        hash_boosts(h, mv.boosts);
        hash_boosts(h, mv.self_boosts);
        h.str(mv.self_volatile.unwrap_or(""));
        h.u32(mv.secondaries.len() as u32);
        for sec in mv.secondaries {
            h.u8(sec.chance);
            hash_status_id(h, sec.status);
            h.str(sec.volatile_status.unwrap_or(""));
            hash_boosts(h, sec.boosts);
            hash_boosts(h, sec.self_boosts);
            h.u32(sec.unmodelled.len() as u32);
            for u in sec.unmodelled {
                h.str(u);
            }
        }
        h.u8(match mv.self_switch {
            None => 0,
            Some(pikapro_data::SelfSwitch::Switch) => 1,
            Some(pikapro_data::SelfSwitch::CopyVolatile) => 2,
            Some(pikapro_data::SelfSwitch::ShedTail) => 3,
        });
        h.u8(u8::from(mv.force_switch) | (u8::from(mv.ohko) << 1) | (u8::from(mv.self_destruct) << 2));
        for opt in [mv.side_condition, mv.slot_condition, mv.weather, mv.terrain, mv.pseudo_weather] {
            h.str(opt.unwrap_or(""));
        }
        hash_nonstandard(h, mv.nonstandard);
        h.u32(mv.unmodelled.len() as u32);
        for u in mv.unmodelled {
            h.str(u);
        }
    }

    h.u32(dex.abilities.len() as u32);
    for ab in dex.abilities {
        h.str(ab.name);
        h.u16(ab.num as u16);
        h.u8(ab.flags.0);
        hash_nonstandard(h, ab.nonstandard);
        h.u128(ab.events.0);
        h.u128(ab.events_prefixed.0);
        h.u8(u8::from(ab.suppress_weather));
        h.u32(ab.handlers.len() as u32);
        for hd in ab.handlers {
            h.u8(hd.event as u8);
            h.u8(hd.prefix as u8);
            h.u8(hd.order.unwrap_or(255));
            h.u8(hd.priority as u8);
            h.u8(hd.sub_order);
            h.u8(u8::from(hd.via_start));
        }
    }

    h.u32(dex.items.len() as u32);
    for it in dex.items {
        h.str(it.name);
        h.u16(it.num as u16);
        h.u8(it.fling_power.unwrap_or(255));
        h.u8(u8::from(it.is_berry) | (u8::from(it.is_gem) << 1) | (u8::from(it.is_choice) << 2));
        h.u32(it.mega.len() as u32);
        for &(from, to) in it.mega {
            h.u16(from.0);
            h.u16(to.0);
        }
        hash_nonstandard(h, it.nonstandard);
        h.u128(it.events.0);
        h.u128(it.events_prefixed.0);
        h.u32(it.handlers.len() as u32);
        for hd in it.handlers {
            h.u8(hd.event as u8);
            h.u8(hd.prefix as u8);
            h.u8(hd.order.unwrap_or(255));
            h.u8(hd.priority as u8);
            h.u8(hd.sub_order);
            h.u8(u8::from(hd.via_start));
        }
    }
}

pub(crate) fn data_fingerprint() -> u64 {
    static FP: OnceLock<u64> = OnceLock::new();
    *FP.get_or_init(|| {
        let mut h = Fnv64::new();
        hash_dex(&mut h, &pikapro_data::gen9::DEX);
        hash_dex(&mut h, &pikapro_data::champions::DEX);
        h.u32(Regulation::ALL.len() as u32);
        for &r in Regulation::ALL {
            let info = r.info();
            h.str(info.name);
            for f in &info.formats {
                h.str(f.id);
                h.str(f.name);
            }
            h.u32(info.bans.len() as u32);
            for b in info.bans {
                match *b {
                    pikapro_data::Ban::Pokemon(s) => {
                        h.u8(0);
                        h.u16(s.0);
                    }
                    pikapro_data::Ban::BasePokemon(s) => {
                        h.u8(1);
                        h.u16(s.0);
                    }
                    pikapro_data::Ban::Move(m) => {
                        h.u8(2);
                        h.u16(m.0);
                    }
                    pikapro_data::Ban::Ability(a) => {
                        h.u8(3);
                        h.u16(a.0);
                    }
                    pikapro_data::Ban::Item(i) => {
                        h.u8(4);
                        h.u16(i.0);
                    }
                    _ => h.u8(255),
                }
            }
        }
        h.0
    })
}
