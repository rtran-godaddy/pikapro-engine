//! Low-level binary codec, framing, CRC-32 checksum and game-data fingerprint.

use std::sync::OnceLock;

use pikapro_data::{
    AbilityData, AbilitySlots, Dex, Effectiveness, EventHandler, Fraction, GenderRule, ItemData, MoveCategory,
    MoveData, MoveTarget, Nature, Nonstandard, Regulation, RegulationInfo, RegulationShowdownFormat, Secondary,
    SelfSwitch, SpeciesData, Stat, StatBoosts, StatusId, TeraType, Type, TypeSet,
};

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

fn hash_type(h: &mut Fnv64, ty: Option<Type>) {
    h.u8(ty.map_or(255, |t| t as u8));
}

fn hash_strs(h: &mut Fnv64, strs: &[&str]) {
    h.u32(strs.len() as u32);
    for s in strs {
        h.str(s);
    }
}

fn hash_boosts(h: &mut Fnv64, b: Option<StatBoosts>) {
    match b {
        None => h.u8(0),
        Some(StatBoosts { stages, order }) => {
            h.u8(1);
            for s in stages {
                h.u8(s as u8);
            }
            for o in order {
                h.u8(o as u8);
            }
        }
    }
}

// The rows are destructured without `..`, so that a new data field fails to
// compile here until it is hashed.

fn hash_species(h: &mut Fnv64, species: &SpeciesData) {
    let SpeciesData {
        name,
        num,
        types,
        base_stats,
        abilities,
        weight_hg,
        gender,
        base_species,
        forme,
        required_items,
        battle_only,
        required_tera_type,
        max_hp,
        nfe,
        paradox,
        nonstandard,
    } = *species;
    h.str(name);
    h.u16(num as u16);
    let TypeSet { primary, secondary } = types;
    h.u8(primary as u8);
    hash_type(h, secondary);
    h.bytes(&base_stats.0);
    let AbilitySlots { primary, secondary, hidden, special } = abilities;
    h.u16(primary.0);
    for slot in [secondary, hidden, special] {
        h.u16(slot.map_or(u16::MAX, |a| a.0));
    }
    h.u16(weight_hg);
    match gender {
        GenderRule::Male => h.u8(0),
        GenderRule::Female => h.u8(1),
        GenderRule::Genderless => h.u8(2),
        GenderRule::Ratio { male_per_mille } => {
            h.u8(3);
            h.u16(male_per_mille);
        }
    }
    h.u16(base_species.0);
    h.str(forme);
    h.u32(required_items.len() as u32);
    for item in required_items {
        h.u16(item.0);
    }
    h.u8(u8::from(battle_only));
    h.u8(match required_tera_type {
        None => 0,
        Some(TeraType::Type(t)) => 1 + t as u8,
        Some(TeraType::Stellar) => 255,
    });
    h.u16(max_hp.unwrap_or(0));
    h.u8(u8::from(nfe) | (u8::from(paradox) << 1));
    hash_nonstandard(h, nonstandard);
}

fn hash_secondary(h: &mut Fnv64, secondary: &Secondary) {
    let Secondary { chance, status, volatile_status, boosts, self_boosts, unmodelled } = *secondary;
    h.u8(chance);
    hash_status_id(h, status);
    h.str(volatile_status.unwrap_or(""));
    hash_boosts(h, boosts);
    hash_boosts(h, self_boosts);
    hash_strs(h, unmodelled);
}

fn hash_move(h: &mut Fnv64, mv: &MoveData) {
    let MoveData {
        name,
        num,
        ty,
        category,
        base_power,
        accuracy,
        pp,
        priority,
        target,
        flags,
        crit_ratio,
        multihit,
        drain,
        recoil,
        heal,
        status,
        volatile_status,
        boosts,
        self_boosts,
        self_volatile,
        secondaries,
        self_switch,
        force_switch,
        ohko,
        self_destruct,
        side_condition,
        slot_condition,
        weather,
        terrain,
        pseudo_weather,
        nonstandard,
        unmodelled,
    } = *mv;
    h.str(name);
    h.u16(num as u16);
    h.u8(ty as u8);
    h.u8(match category {
        MoveCategory::Physical => 0,
        MoveCategory::Special => 1,
        MoveCategory::Status => 2,
    });
    h.u8(base_power);
    h.u8(pp);
    h.u8(match target {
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
    h.u8(accuracy.unwrap_or(255));
    h.u8(priority as u8);
    h.u64(flags.0);
    h.u8(crit_ratio);
    match multihit {
        None => h.u8(0),
        Some((a, b)) => {
            h.u8(1);
            h.u8(a);
            h.u8(b);
        }
    }
    for frac in [drain, recoil, heal] {
        match frac {
            None => h.u8(0),
            Some(Fraction { numerator, denominator }) => {
                h.u8(1);
                h.u8(numerator);
                h.u8(denominator);
            }
        }
    }
    hash_status_id(h, status);
    h.str(volatile_status.unwrap_or(""));
    hash_boosts(h, boosts);
    hash_boosts(h, self_boosts);
    h.str(self_volatile.unwrap_or(""));
    h.u32(secondaries.len() as u32);
    for sec in secondaries {
        hash_secondary(h, sec);
    }
    h.u8(match self_switch {
        None => 0,
        Some(SelfSwitch::Switch) => 1,
        Some(SelfSwitch::CopyVolatile) => 2,
        Some(SelfSwitch::ShedTail) => 3,
    });
    h.u8(u8::from(force_switch) | (u8::from(ohko) << 1) | (u8::from(self_destruct) << 2));
    for opt in [side_condition, slot_condition, weather, terrain, pseudo_weather] {
        h.str(opt.unwrap_or(""));
    }
    hash_nonstandard(h, nonstandard);
    hash_strs(h, unmodelled);
}

fn hash_handlers(h: &mut Fnv64, handlers: &[EventHandler]) {
    h.u32(handlers.len() as u32);
    for handler in handlers {
        let EventHandler { event, prefix, order, priority, sub_order, via_start } = *handler;
        h.u8(event as u8);
        h.u8(prefix as u8);
        h.u8(order.unwrap_or(255));
        h.u8(priority as u8);
        h.u8(sub_order);
        h.u8(u8::from(via_start));
    }
}

fn hash_ability(h: &mut Fnv64, ability: &AbilityData) {
    let AbilityData { name, num, flags, nonstandard, handlers, events, events_prefixed, suppress_weather } = *ability;
    h.str(name);
    h.u16(num as u16);
    h.u8(flags.0);
    hash_nonstandard(h, nonstandard);
    h.u128(events.0);
    h.u128(events_prefixed.0);
    h.u8(u8::from(suppress_weather));
    hash_handlers(h, handlers);
}

fn hash_item(h: &mut Fnv64, item: &ItemData) {
    let ItemData {
        name,
        num,
        fling_power,
        is_berry,
        is_gem,
        is_choice,
        mega,
        nonstandard,
        handlers,
        events,
        events_prefixed,
        ignore_klutz,
        is_primal_orb,
        is_pokeball,
        boosts,
        plate,
        is_z_crystal,
    } = *item;
    h.str(name);
    h.u16(num as u16);
    h.u8(fling_power.unwrap_or(255));
    for flag in [is_berry, is_gem, is_choice, ignore_klutz, is_primal_orb, is_pokeball, is_z_crystal] {
        h.u8(u8::from(flag));
    }
    h.u32(mega.len() as u32);
    for &(from, to) in mega {
        h.u16(from.0);
        h.u16(to.0);
    }
    hash_nonstandard(h, nonstandard);
    h.u128(events.0);
    h.u128(events_prefixed.0);
    hash_handlers(h, handlers);
    hash_boosts(h, boosts);
    hash_type(h, plate);
}

fn hash_dex(h: &mut Fnv64, dex: &Dex) {
    // `names` only sorts the rows' names, which are hashed with the rows.
    let Dex { name, species, moves, abilities, items, names: _ } = *dex;
    h.str(name);
    h.u32(species.len() as u32);
    for row in species {
        hash_species(h, row);
    }
    h.u32(moves.len() as u32);
    for row in moves {
        hash_move(h, row);
    }
    h.u32(abilities.len() as u32);
    for row in abilities {
        hash_ability(h, row);
    }
    h.u32(items.len() as u32);
    for row in items {
        hash_item(h, row);
    }
}

fn hash_type_chart(h: &mut Fnv64, chart: &[[Effectiveness; Type::COUNT]; Type::COUNT]) {
    for &e in chart.iter().flatten() {
        match e {
            Effectiveness::Immune => h.u8(0),
            Effectiveness::Exp(n) => {
                h.u8(1);
                h.u8(n as u8);
            }
        }
    }
}

fn hash_natures(h: &mut Fnv64) {
    for nature in Nature::ALL {
        for stat in Stat::ALL {
            h.u16(nature.multiplier_tenths(stat));
        }
    }
}

fn hash_regulation(h: &mut Fnv64, info: &RegulationInfo) {
    let RegulationInfo { name, formats, bans } = *info;
    h.str(name);
    for format in formats {
        let RegulationShowdownFormat { id, name, ruleset } = format;
        h.str(id);
        h.str(name);
        hash_strs(h, ruleset);
    }
    h.u32(bans.len() as u32);
    for ban in bans {
        // `Ban` is non-exhaustive: its text covers a kind added later.
        h.str(&format!("{ban:?}"));
    }
}

pub(crate) fn data_fingerprint() -> u64 {
    static FP: OnceLock<u64> = OnceLock::new();
    *FP.get_or_init(|| {
        let mut h = Fnv64::new();
        hash_dex(&mut h, &pikapro_data::gen9::DEX);
        hash_dex(&mut h, &pikapro_data::champions::DEX);
        let chart = Type::ALL.map(|attacker| Type::ALL.map(|defender| attacker.against(defender)));
        hash_type_chart(&mut h, &chart);
        hash_natures(&mut h);
        h.u32(Regulation::ALL.len() as u32);
        for &r in Regulation::ALL {
            hash_regulation(&mut h, r.info());
        }
        h.0
    })
}

#[cfg(test)]
mod tests {
    use pikapro_data::BoostId;
    use pikapro_data::gen9::DEX;

    use super::*;

    fn hashed(f: impl FnOnce(&mut Fnv64)) -> u64 {
        let mut h = Fnv64::new();
        f(&mut h);
        h.0
    }

    #[test]
    fn every_item_field_changes_the_fingerprint() {
        let base = DEX.items[0];
        let handler = [EventHandler::new(pikapro_data::Event::Hit, pikapro_data::EventPrefix::Any)];
        let handler: &'static [EventHandler] = Box::leak(Box::new(handler));
        let mega = &[(pikapro_data::SpeciesId(1), pikapro_data::SpeciesId(2))];
        let boosts = StatBoosts::new([1, 0, 0, 0, 0, 0, 0]);
        let mut reordered = boosts;
        reordered.order.swap(BoostId::Atk as usize, BoostId::Def as usize);
        let changed = [
            ItemData { name: "Other", ..base },
            ItemData { num: base.num + 1, ..base },
            ItemData { fling_power: Some(base.fling_power.unwrap_or(0) + 1), ..base },
            ItemData { is_berry: !base.is_berry, ..base },
            ItemData { is_gem: !base.is_gem, ..base },
            ItemData { is_choice: !base.is_choice, ..base },
            ItemData { mega, ..base },
            ItemData { nonstandard: Some(Nonstandard::Unobtainable), ..base },
            ItemData { handlers: handler, ..base },
            ItemData { events: pikapro_data::EventSet(1 << 100), ..base },
            ItemData { events_prefixed: pikapro_data::EventSet(1 << 100), ..base },
            ItemData { ignore_klutz: !base.ignore_klutz, ..base },
            ItemData { is_primal_orb: !base.is_primal_orb, ..base },
            ItemData { is_pokeball: !base.is_pokeball, ..base },
            ItemData { boosts: Some(boosts), ..base },
            ItemData { boosts: Some(reordered), ..base },
            ItemData { plate: Some(Type::Fire), ..base },
            ItemData { plate: Some(Type::Water), ..base },
            ItemData { is_z_crystal: !base.is_z_crystal, ..base },
        ];
        let mut hashes: Vec<u64> = changed.iter().map(|item| hashed(|h| hash_item(h, item))).collect();
        hashes.push(hashed(|h| hash_item(h, &base)));
        let count = hashes.len();
        hashes.sort_unstable();
        hashes.dedup();
        assert_eq!(hashes.len(), count, "two different items hash the same");
    }

    #[test]
    fn a_type_matchup_changes_the_fingerprint() {
        let chart = Type::ALL.map(|a| Type::ALL.map(|d| a.against(d)));
        let base = hashed(|h| hash_type_chart(h, &chart));
        for e in [Effectiveness::Immune, Effectiveness::Exp(1), Effectiveness::Exp(-1)] {
            let mut other = chart;
            assert_eq!(other[Type::Normal as usize][Type::Normal as usize], Effectiveness::NEUTRAL);
            other[Type::Normal as usize][Type::Normal as usize] = e;
            assert_ne!(hashed(|h| hash_type_chart(h, &other)), base);
        }
    }
}
