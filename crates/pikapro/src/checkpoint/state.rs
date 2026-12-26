//! Exhaustive serialization, deserialization and invariant validation for
//! [`Battle`] and every state type it owns.
//!
//! Every struct is destructured without `..` on both encode and decode, so
//! adding a field to the battle state fails to compile until it is handled
//! here.

use pikapro_data::{
    AbilityId, BoostId, Dex, ItemId, MoveCategory, MoveId, MoveTarget, Nature, Regulation, SpeciesId, StatBoosts,
    Stats, StatusId, Type, TypeSet,
};

use super::CheckpointError;
use super::codec::{Decoder, Encoder};
use super::event::{decode_event_log, encode_event_log};
use crate::battle::Battle;
use crate::choice::{Choice, SlotAction, Target, TeamOrder};
use crate::format::{Clauses, Format, GameType, Gimmick, Gimmicks, LevelRule, Mechanics, StatSystem, TeamPreview};
use crate::outcome::{
    CERTAIN, Drawn, Label, NO_EFFECT, Named, OutcomeKind, OutcomeName, OutcomeValue, Outcomes, QueryDamageCapture,
    RANGE,
};
use crate::request::Request;
use crate::resolve::events::{Condition, Effect, MoveHitData, MoveState};
use crate::resolve::queue::{Action, ActionKind, MonRef, QUEUE_CAPACITY, Queue};
use crate::resolve::{self, CalledMove, FaintData, OrderState};
use crate::result::{BattleResult, EndReason};
use crate::rng::{Backend, BattleRng, Seed};
use crate::state::{
    AbilityState, BattleState, Boosts, DamagedBy, EndlessState, FieldState, FutureMove, ItemState, MAX_ACTIVE,
    MAX_MOVES, MAX_TEAM, MoveRecord, MoveResult, MoveSlot, ORDER_CAPACITY, PokemonState, Position, PseudoWeather,
    SideCondition, SideConditions, SideId, SideState, SlotCondition, SlotConditions, Status, SwitchFlag, Terrain,
    TransformBase, VolatileCounters, Volatiles, Weather, Wish,
};
use crate::team::Gender;
use crate::util::StackVec;

/// Upper bound on RNG trace entries or outcome records in a checkpoint.
const MAX_TRACE_ENTRIES: usize = 1_000_000;
/// No Pokémon's stat comes near this (level 100 stats stay under 1,000).
const MAX_STAT: u16 = 2047;
/// Headroom left in the engine's running order counters, which count up to
/// their integer type's limit at most once per turn limit of play.
const MAX_ORDER: u16 = u16::MAX / 2;
const MAX_OUTCOME_NAMES: usize = 65_536;
const MAX_OUTCOME_RECORDS: usize = 1_000_000;

// ---------------------------------------------------------------------------
// Primitive / dex-checked codecs.

pub(crate) fn encode_side_id(enc: &mut Encoder, s: SideId) {
    enc.write_u8(match s {
        SideId::P1 => 0,
        SideId::P2 => 1,
    });
}

pub(crate) fn decode_side_id(dec: &mut Decoder<'_>) -> Result<SideId, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(SideId::P1),
        1 => Ok(SideId::P2),
        _ => Err(CheckpointError::InvalidData("invalid SideId")),
    }
}

pub(crate) fn encode_position(enc: &mut Encoder, p: Position) {
    let Position { side, slot } = p;
    encode_side_id(enc, side);
    enc.write_u8(slot);
}

pub(crate) fn decode_position(dec: &mut Decoder<'_>) -> Result<Position, CheckpointError> {
    let side = decode_side_id(dec)?;
    let slot = dec.read_u8()?;
    if (slot as usize) >= MAX_ACTIVE {
        return Err(CheckpointError::InvalidData("Position slot out of range"));
    }
    Ok(Position { side, slot })
}

/// A position in a named or recorded outcome: these name a Pokémon off the
/// field by its team position, and are only ever compared.
fn decode_outcome_position(dec: &mut Decoder<'_>) -> Result<Position, CheckpointError> {
    let side = decode_side_id(dec)?;
    let slot = dec.read_u8()?;
    if (slot as usize) >= MAX_TEAM {
        return Err(CheckpointError::InvalidData("outcome position out of range"));
    }
    Ok(Position { side, slot })
}

pub(crate) fn encode_species_id(enc: &mut Encoder, id: SpeciesId) {
    enc.write_u16(id.0);
}

pub(crate) fn decode_species_id(dec: &mut Decoder<'_>, dex: &Dex) -> Result<SpeciesId, CheckpointError> {
    let raw = dec.read_u16()?;
    if (raw as usize) >= dex.species.len() {
        return Err(CheckpointError::InvalidData("SpeciesId out of dex bounds"));
    }
    Ok(SpeciesId(raw))
}

pub(crate) fn encode_move_id(enc: &mut Encoder, id: MoveId) {
    enc.write_u16(id.0);
}

pub(crate) fn decode_move_id(dec: &mut Decoder<'_>, dex: &Dex) -> Result<MoveId, CheckpointError> {
    let raw = dec.read_u16()?;
    if (raw as usize) >= dex.moves.len() {
        return Err(CheckpointError::InvalidData("MoveId out of dex bounds"));
    }
    Ok(MoveId(raw))
}

fn decode_action_move_id(dec: &mut Decoder<'_>, dex: &Dex) -> Result<MoveId, CheckpointError> {
    let raw = dec.read_u16()?;
    let id = MoveId(raw);
    if (raw as usize) < dex.moves.len() || id == resolve::RECHARGE || id == resolve::LOCKED_MOVE_EFFECT {
        Ok(id)
    } else {
        Err(CheckpointError::InvalidData("action MoveId out of bounds"))
    }
}

pub(crate) fn encode_ability_id(enc: &mut Encoder, id: AbilityId) {
    enc.write_u16(id.0);
}

pub(crate) fn decode_ability_id(dec: &mut Decoder<'_>, dex: &Dex) -> Result<AbilityId, CheckpointError> {
    let raw = dec.read_u16()?;
    if (raw as usize) >= dex.abilities.len() {
        return Err(CheckpointError::InvalidData("AbilityId out of dex bounds"));
    }
    Ok(AbilityId(raw))
}

pub(crate) fn encode_item_id(enc: &mut Encoder, id: ItemId) {
    enc.write_u16(id.0);
}

pub(crate) fn decode_item_id(dec: &mut Decoder<'_>, dex: &Dex) -> Result<ItemId, CheckpointError> {
    let raw = dec.read_u16()?;
    if (raw as usize) >= dex.items.len() {
        return Err(CheckpointError::InvalidData("ItemId out of dex bounds"));
    }
    Ok(ItemId(raw))
}

pub(crate) fn encode_type(enc: &mut Encoder, t: Type) {
    enc.write_u8(match t {
        Type::Normal => 0,
        Type::Fire => 1,
        Type::Water => 2,
        Type::Electric => 3,
        Type::Grass => 4,
        Type::Ice => 5,
        Type::Fighting => 6,
        Type::Poison => 7,
        Type::Ground => 8,
        Type::Flying => 9,
        Type::Psychic => 10,
        Type::Bug => 11,
        Type::Rock => 12,
        Type::Ghost => 13,
        Type::Dragon => 14,
        Type::Dark => 15,
        Type::Steel => 16,
        Type::Fairy => 17,
        Type::Stellar => 18,
        Type::Unknown => 19,
    });
}

pub(crate) fn decode_type(dec: &mut Decoder<'_>) -> Result<Type, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(Type::Normal),
        1 => Ok(Type::Fire),
        2 => Ok(Type::Water),
        3 => Ok(Type::Electric),
        4 => Ok(Type::Grass),
        5 => Ok(Type::Ice),
        6 => Ok(Type::Fighting),
        7 => Ok(Type::Poison),
        8 => Ok(Type::Ground),
        9 => Ok(Type::Flying),
        10 => Ok(Type::Psychic),
        11 => Ok(Type::Bug),
        12 => Ok(Type::Rock),
        13 => Ok(Type::Ghost),
        14 => Ok(Type::Dragon),
        15 => Ok(Type::Dark),
        16 => Ok(Type::Steel),
        17 => Ok(Type::Fairy),
        18 => Ok(Type::Stellar),
        19 => Ok(Type::Unknown),
        _ => Err(CheckpointError::InvalidData("invalid Type")),
    }
}

pub(crate) fn encode_type_set(enc: &mut Encoder, ts: TypeSet) {
    let TypeSet { primary, secondary } = ts;
    encode_type(enc, primary);
    enc.write_opt(secondary, encode_type);
}

pub(crate) fn decode_type_set(dec: &mut Decoder<'_>) -> Result<TypeSet, CheckpointError> {
    let primary = decode_type(dec)?;
    let secondary = dec.read_opt(decode_type)?;
    Ok(TypeSet { primary, secondary })
}

pub(crate) fn encode_nature(enc: &mut Encoder, n: Nature) {
    enc.write_u8(n as u8);
}

pub(crate) fn decode_nature(dec: &mut Decoder<'_>) -> Result<Nature, CheckpointError> {
    let idx = dec.read_u8()? as usize;
    Nature::ALL.get(idx).copied().ok_or(CheckpointError::InvalidData("invalid Nature"))
}

pub(crate) fn encode_gender(enc: &mut Encoder, g: Gender) {
    enc.write_u8(match g {
        Gender::Male => 0,
        Gender::Female => 1,
        Gender::Genderless => 2,
    });
}

pub(crate) fn decode_gender(dec: &mut Decoder<'_>) -> Result<Gender, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(Gender::Male),
        1 => Ok(Gender::Female),
        2 => Ok(Gender::Genderless),
        _ => Err(CheckpointError::InvalidData("invalid Gender")),
    }
}

pub(crate) fn encode_boost_id(enc: &mut Encoder, b: BoostId) {
    enc.write_u8(match b {
        BoostId::Atk => 0,
        BoostId::Def => 1,
        BoostId::SpA => 2,
        BoostId::SpD => 3,
        BoostId::Spe => 4,
        BoostId::Accuracy => 5,
        BoostId::Evasion => 6,
    });
}

pub(crate) fn decode_boost_id(dec: &mut Decoder<'_>) -> Result<BoostId, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(BoostId::Atk),
        1 => Ok(BoostId::Def),
        2 => Ok(BoostId::SpA),
        3 => Ok(BoostId::SpD),
        4 => Ok(BoostId::Spe),
        5 => Ok(BoostId::Accuracy),
        6 => Ok(BoostId::Evasion),
        _ => Err(CheckpointError::InvalidData("invalid BoostId")),
    }
}

fn encode_stat_boosts(enc: &mut Encoder, sb: StatBoosts) {
    let StatBoosts { stages, order } = sb;
    for s in stages {
        enc.write_i8(s);
    }
    for b in order {
        encode_boost_id(enc, b);
    }
}

fn decode_stat_boosts(dec: &mut Decoder<'_>) -> Result<StatBoosts, CheckpointError> {
    let mut stages = [0i8; 7];
    for s in &mut stages {
        let v = dec.read_i8()?;
        if !(-12..=12).contains(&v) {
            return Err(CheckpointError::InvalidData("StatBoosts stage out of range"));
        }
        *s = v;
    }
    let mut order = [BoostId::Atk; 7];
    let mut seen = 0u8;
    for b in &mut order {
        let id = decode_boost_id(dec)?;
        let bit = 1u8 << (id as u8);
        if seen & bit != 0 {
            return Err(CheckpointError::InvalidData("duplicate BoostId in StatBoosts order"));
        }
        seen |= bit;
        *b = id;
    }
    Ok(StatBoosts { stages, order })
}

pub(crate) fn encode_move_category(enc: &mut Encoder, c: MoveCategory) {
    enc.write_u8(match c {
        MoveCategory::Physical => 0,
        MoveCategory::Special => 1,
        MoveCategory::Status => 2,
    });
}

pub(crate) fn decode_move_category(dec: &mut Decoder<'_>) -> Result<MoveCategory, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(MoveCategory::Physical),
        1 => Ok(MoveCategory::Special),
        2 => Ok(MoveCategory::Status),
        _ => Err(CheckpointError::InvalidData("invalid MoveCategory")),
    }
}

fn encode_move_target(enc: &mut Encoder, t: MoveTarget) {
    enc.write_u8(match t {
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
}

fn decode_move_target(dec: &mut Decoder<'_>) -> Result<MoveTarget, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(MoveTarget::Normal),
        1 => Ok(MoveTarget::AdjacentFoe),
        2 => Ok(MoveTarget::AdjacentAlly),
        3 => Ok(MoveTarget::AdjacentAllyOrSelf),
        4 => Ok(MoveTarget::Any),
        5 => Ok(MoveTarget::AllAdjacentFoes),
        6 => Ok(MoveTarget::AllAdjacent),
        7 => Ok(MoveTarget::User),
        8 => Ok(MoveTarget::Allies),
        9 => Ok(MoveTarget::AllySide),
        10 => Ok(MoveTarget::FoeSide),
        11 => Ok(MoveTarget::All),
        12 => Ok(MoveTarget::RandomNormal),
        13 => Ok(MoveTarget::AllyTeam),
        14 => Ok(MoveTarget::Scripted),
        _ => Err(CheckpointError::InvalidData("invalid MoveTarget")),
    }
}

fn encode_status_id(enc: &mut Encoder, s: StatusId) {
    enc.write_u8(match s {
        StatusId::Burn => 0,
        StatusId::Paralysis => 1,
        StatusId::Sleep => 2,
        StatusId::Freeze => 3,
        StatusId::Poison => 4,
        StatusId::Toxic => 5,
    });
}

fn decode_status_id(dec: &mut Decoder<'_>) -> Result<StatusId, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(StatusId::Burn),
        1 => Ok(StatusId::Paralysis),
        2 => Ok(StatusId::Sleep),
        3 => Ok(StatusId::Freeze),
        4 => Ok(StatusId::Poison),
        5 => Ok(StatusId::Toxic),
        _ => Err(CheckpointError::InvalidData("invalid StatusId")),
    }
}

pub(crate) fn encode_status(enc: &mut Encoder, s: Status) {
    match s {
        Status::None => enc.write_u8(0),
        Status::Burn => enc.write_u8(1),
        Status::Freeze { turns } => {
            enc.write_u8(2);
            enc.write_u8(turns);
        }
        Status::Paralysis => enc.write_u8(3),
        Status::Poison => enc.write_u8(4),
        Status::Toxic { counter } => {
            enc.write_u8(5);
            enc.write_u8(counter);
        }
        Status::Sleep { turns } => {
            enc.write_u8(6);
            enc.write_u8(turns);
        }
    }
}

pub(crate) fn decode_status(dec: &mut Decoder<'_>) -> Result<Status, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(Status::None),
        1 => Ok(Status::Burn),
        2 => Ok(Status::Freeze { turns: dec.read_u8()? }),
        3 => Ok(Status::Paralysis),
        4 => Ok(Status::Poison),
        5 => Ok(Status::Toxic { counter: dec.read_u8()? }),
        6 => Ok(Status::Sleep { turns: dec.read_u8()? }),
        _ => Err(CheckpointError::InvalidData("invalid Status")),
    }
}

pub(crate) fn encode_weather(enc: &mut Encoder, w: Weather) {
    enc.write_u8(match w {
        Weather::Sun => 0,
        Weather::Rain => 1,
        Weather::Sand => 2,
        Weather::Snow => 3,
        Weather::HarshSun => 4,
        Weather::HeavyRain => 5,
        Weather::StrongWinds => 6,
    });
}

pub(crate) fn decode_weather(dec: &mut Decoder<'_>) -> Result<Weather, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(Weather::Sun),
        1 => Ok(Weather::Rain),
        2 => Ok(Weather::Sand),
        3 => Ok(Weather::Snow),
        4 => Ok(Weather::HarshSun),
        5 => Ok(Weather::HeavyRain),
        6 => Ok(Weather::StrongWinds),
        _ => Err(CheckpointError::InvalidData("invalid Weather")),
    }
}

pub(crate) fn encode_terrain(enc: &mut Encoder, t: Terrain) {
    enc.write_u8(match t {
        Terrain::Electric => 0,
        Terrain::Grassy => 1,
        Terrain::Misty => 2,
        Terrain::Psychic => 3,
    });
}

pub(crate) fn decode_terrain(dec: &mut Decoder<'_>) -> Result<Terrain, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(Terrain::Electric),
        1 => Ok(Terrain::Grassy),
        2 => Ok(Terrain::Misty),
        3 => Ok(Terrain::Psychic),
        _ => Err(CheckpointError::InvalidData("invalid Terrain")),
    }
}

fn encode_pseudo_weather(enc: &mut Encoder, pw: PseudoWeather) {
    enc.write_u8(match pw {
        PseudoWeather::TrickRoom => 0,
        PseudoWeather::Gravity => 1,
        PseudoWeather::MagicRoom => 2,
        PseudoWeather::WonderRoom => 3,
        PseudoWeather::FairyLock => 4,
        PseudoWeather::EchoedVoice => 5,
    });
}

fn decode_pseudo_weather(dec: &mut Decoder<'_>) -> Result<PseudoWeather, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(PseudoWeather::TrickRoom),
        1 => Ok(PseudoWeather::Gravity),
        2 => Ok(PseudoWeather::MagicRoom),
        3 => Ok(PseudoWeather::WonderRoom),
        4 => Ok(PseudoWeather::FairyLock),
        5 => Ok(PseudoWeather::EchoedVoice),
        _ => Err(CheckpointError::InvalidData("invalid PseudoWeather")),
    }
}

pub(crate) fn encode_side_condition(enc: &mut Encoder, c: SideCondition) {
    enc.write_u8(match c {
        SideCondition::Reflect => 0,
        SideCondition::LightScreen => 1,
        SideCondition::AuroraVeil => 2,
        SideCondition::Tailwind => 3,
        SideCondition::Safeguard => 4,
        SideCondition::Mist => 5,
        SideCondition::WideGuard => 6,
        SideCondition::QuickGuard => 7,
        SideCondition::StealthRock => 8,
        SideCondition::Spikes => 9,
        SideCondition::ToxicSpikes => 10,
        SideCondition::StickyWeb => 11,
        SideCondition::FirePledge => 12,
        SideCondition::GrassPledge => 13,
        SideCondition::WaterPledge => 14,
    });
}

pub(crate) fn decode_side_condition(dec: &mut Decoder<'_>) -> Result<SideCondition, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(SideCondition::Reflect),
        1 => Ok(SideCondition::LightScreen),
        2 => Ok(SideCondition::AuroraVeil),
        3 => Ok(SideCondition::Tailwind),
        4 => Ok(SideCondition::Safeguard),
        5 => Ok(SideCondition::Mist),
        6 => Ok(SideCondition::WideGuard),
        7 => Ok(SideCondition::QuickGuard),
        8 => Ok(SideCondition::StealthRock),
        9 => Ok(SideCondition::Spikes),
        10 => Ok(SideCondition::ToxicSpikes),
        11 => Ok(SideCondition::StickyWeb),
        12 => Ok(SideCondition::FirePledge),
        13 => Ok(SideCondition::GrassPledge),
        14 => Ok(SideCondition::WaterPledge),
        _ => Err(CheckpointError::InvalidData("invalid SideCondition")),
    }
}

fn encode_slot_condition(enc: &mut Encoder, c: SlotCondition) {
    enc.write_u8(match c {
        SlotCondition::Wish => 0,
        SlotCondition::HealingWish => 1,
        SlotCondition::LunarDance => 2,
        SlotCondition::RevivalBlessing => 3,
        SlotCondition::FutureMove => 4,
    });
}

fn decode_slot_condition(dec: &mut Decoder<'_>) -> Result<SlotCondition, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(SlotCondition::Wish),
        1 => Ok(SlotCondition::HealingWish),
        2 => Ok(SlotCondition::LunarDance),
        3 => Ok(SlotCondition::RevivalBlessing),
        4 => Ok(SlotCondition::FutureMove),
        _ => Err(CheckpointError::InvalidData("invalid SlotCondition")),
    }
}

fn encode_gimmick(enc: &mut Encoder, g: Gimmick) {
    enc.write_u8(match g {
        Gimmick::Terastallize => 0,
        Gimmick::MegaEvolve => 1,
    });
}

fn decode_gimmick(dec: &mut Decoder<'_>) -> Result<Gimmick, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(Gimmick::Terastallize),
        1 => Ok(Gimmick::MegaEvolve),
        _ => Err(CheckpointError::InvalidData("invalid Gimmick")),
    }
}

fn encode_gimmicks(enc: &mut Encoder, g: Gimmicks) {
    enc.write_u8(g.0);
}

fn decode_gimmicks(dec: &mut Decoder<'_>) -> Result<Gimmicks, CheckpointError> {
    let raw = dec.read_u8()?;
    let valid = (Gimmick::Terastallize as u8) | (Gimmick::MegaEvolve as u8);
    if raw & !valid != 0 {
        return Err(CheckpointError::InvalidData("invalid Gimmicks bitmask"));
    }
    Ok(Gimmicks(raw))
}

// ---------------------------------------------------------------------------
// Format.

fn encode_format(enc: &mut Encoder, format: &Format) {
    let Format {
        id,
        dex,
        mechanics,
        game_type,
        stat_system,
        team_size,
        team_preview,
        level,
        gimmicks,
        clauses,
        turn_limit,
        obtainable_abilities,
        cartridge_overflow,
        endless_battle_clause,
        banned_trapping_abilities,
        sleep_clause_mod,
        illusion_level_mod,
        random_teams,
        regulation,
    } = format;

    enc.write_str(id);
    enc.write_u8(if core::ptr::eq(*dex, &pikapro_data::gen9::DEX) {
        0
    } else if core::ptr::eq(*dex, &pikapro_data::champions::DEX) {
        1
    } else {
        255
    });
    enc.write_u8(match mechanics {
        Mechanics::ScarletViolet => 0,
        Mechanics::Champions => 1,
    });
    enc.write_u8(match game_type {
        GameType::Singles => 0,
        GameType::Doubles => 1,
    });
    enc.write_u8(match stat_system {
        StatSystem::EffortValues => 0,
        StatSystem::StatPoints => 1,
    });
    enc.write_u8(team_size.0);
    enc.write_u8(team_size.1);
    match *team_preview {
        TeamPreview::None => enc.write_u8(0),
        TeamPreview::All => enc.write_u8(1),
        TeamPreview::Pick(n) => {
            enc.write_u8(2);
            enc.write_u8(n);
        }
    }
    match *level {
        LevelRule::AsSet => enc.write_u8(0),
        LevelRule::AdjustDown(n) => {
            enc.write_u8(1);
            enc.write_u8(n);
        }
        LevelRule::Adjust(n) => {
            enc.write_u8(2);
            enc.write_u8(n);
        }
    }
    encode_gimmicks(enc, *gimmicks);
    let Clauses { species, item } = *clauses;
    enc.write_bool(species);
    enc.write_bool(item);
    enc.write_u16(*turn_limit);
    enc.write_bool(*obtainable_abilities);
    enc.write_bool(*cartridge_overflow);
    enc.write_bool(*endless_battle_clause);
    let banned_tag = if banned_trapping_abilities.is_empty() {
        0u8
    } else if *banned_trapping_abilities == Format::gen9_ou().banned_trapping_abilities {
        1u8
    } else {
        255u8
    };
    enc.write_u8(banned_tag);
    enc.write_bool(*sleep_clause_mod);
    enc.write_bool(*illusion_level_mod);
    enc.write_bool(*random_teams);
    enc.write_opt(*regulation, |enc, r| {
        let idx = Regulation::ALL.iter().position(|&x| x == r).expect("regulation in Regulation::ALL");
        enc.write_u8(idx as u8);
    });
}

fn decode_format(dec: &mut Decoder<'_>) -> Result<Format, CheckpointError> {
    let id_str = dec.read_str()?;
    let id: &'static str = Format::presets()
        .iter()
        .find(|p| p.id == id_str)
        .map(|p| p.id)
        .ok_or(CheckpointError::InvalidData("unknown Format id"))?;
    let dex: &'static Dex = match dec.read_u8()? {
        0 => &pikapro_data::gen9::DEX,
        1 => &pikapro_data::champions::DEX,
        _ => return Err(CheckpointError::InvalidData("unknown Dex tag")),
    };
    let mechanics = match dec.read_u8()? {
        0 => Mechanics::ScarletViolet,
        1 => Mechanics::Champions,
        _ => return Err(CheckpointError::InvalidData("invalid Mechanics")),
    };
    let game_type = match dec.read_u8()? {
        0 => GameType::Singles,
        1 => GameType::Doubles,
        _ => return Err(CheckpointError::InvalidData("invalid GameType")),
    };
    let stat_system = match dec.read_u8()? {
        0 => StatSystem::EffortValues,
        1 => StatSystem::StatPoints,
        _ => return Err(CheckpointError::InvalidData("invalid StatSystem")),
    };
    let team_min = dec.read_u8()?;
    let team_max = dec.read_u8()?;
    if team_max == 0 || (team_max as usize) > MAX_TEAM || team_min > team_max {
        return Err(CheckpointError::InvalidData("invalid Format team_size"));
    }
    let team_preview = match dec.read_u8()? {
        0 => TeamPreview::None,
        1 => TeamPreview::All,
        2 => {
            let n = dec.read_u8()?;
            if n == 0 || (n as usize) > MAX_TEAM {
                return Err(CheckpointError::InvalidData("invalid TeamPreview::Pick count"));
            }
            TeamPreview::Pick(n)
        }
        _ => return Err(CheckpointError::InvalidData("invalid TeamPreview")),
    };
    let level = match dec.read_u8()? {
        0 => LevelRule::AsSet,
        1 => {
            let n = dec.read_u8()?;
            if !(1..=100).contains(&n) {
                return Err(CheckpointError::InvalidData("invalid LevelRule::AdjustDown"));
            }
            LevelRule::AdjustDown(n)
        }
        2 => {
            let n = dec.read_u8()?;
            if !(1..=100).contains(&n) {
                return Err(CheckpointError::InvalidData("invalid LevelRule::Adjust"));
            }
            LevelRule::Adjust(n)
        }
        _ => return Err(CheckpointError::InvalidData("invalid LevelRule")),
    };
    let gimmicks = decode_gimmicks(dec)?;
    let clauses = Clauses { species: dec.read_bool()?, item: dec.read_bool()? };
    let turn_limit = dec.read_u16()?;
    if turn_limit == 0 {
        return Err(CheckpointError::InvalidData("Format turn_limit must be > 0"));
    }
    let obtainable_abilities = dec.read_bool()?;
    let cartridge_overflow = dec.read_bool()?;
    let endless_battle_clause = dec.read_bool()?;
    let banned_trapping_abilities: &'static [AbilityId] = match dec.read_u8()? {
        0 => &[],
        1 => Format::gen9_ou().banned_trapping_abilities,
        _ => return Err(CheckpointError::InvalidData("invalid banned_trapping_abilities tag")),
    };
    let sleep_clause_mod = dec.read_bool()?;
    let illusion_level_mod = dec.read_bool()?;
    let random_teams = dec.read_bool()?;
    let regulation = dec.read_opt(|dec| {
        let idx = dec.read_u8()? as usize;
        Regulation::ALL.get(idx).copied().ok_or(CheckpointError::InvalidData("invalid Regulation"))
    })?;

    if matches!(team_preview, TeamPreview::Pick(n) if (n as usize) < game_type.active_per_side()) {
        return Err(CheckpointError::InvalidData("TeamPreview::Pick brings too few"));
    }

    // The rules that shape the state must be the id's own.
    let preset = Format::by_id(id).ok_or(CheckpointError::InvalidData("unknown Format id"))?;
    if !core::ptr::eq(dex, preset.dex)
        || mechanics != preset.mechanics
        || game_type != preset.game_type
        || stat_system != preset.stat_system
    {
        return Err(CheckpointError::InvalidData("Format rules don't match its id"));
    }

    Ok(Format {
        id,
        dex,
        mechanics,
        game_type,
        stat_system,
        team_size: (team_min, team_max),
        team_preview,
        level,
        gimmicks,
        clauses,
        turn_limit,
        obtainable_abilities,
        cartridge_overflow,
        endless_battle_clause,
        banned_trapping_abilities,
        sleep_clause_mod,
        illusion_level_mod,
        random_teams,
        regulation,
    })
}

// ---------------------------------------------------------------------------
// Seed & BattleRng.

fn encode_seed(enc: &mut Encoder, seed: Seed) {
    match seed {
        Seed::Fast(s) => {
            enc.write_u8(0);
            enc.write_u64(s);
        }
        Seed::ShowdownGen5(words) => {
            enc.write_u8(1);
            for w in words {
                enc.write_u16(w);
            }
        }
        Seed::Sodium(key) => {
            enc.write_u8(2);
            enc.write_bytes(&key);
        }
    }
}

fn decode_seed(dec: &mut Decoder<'_>) -> Result<Seed, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(Seed::Fast(dec.read_u64()?)),
        1 => Ok(Seed::ShowdownGen5([dec.read_u16()?, dec.read_u16()?, dec.read_u16()?, dec.read_u16()?])),
        2 => {
            let b = dec.read_exact(32)?;
            let mut key = [0u8; 32];
            key.copy_from_slice(b);
            Ok(Seed::Sodium(key))
        }
        _ => Err(CheckpointError::InvalidData("invalid Seed")),
    }
}

fn encode_rng(enc: &mut Encoder, rng: &BattleRng) {
    let (backend, trace) = rng.checkpoint_parts();
    match backend {
        Backend::Xoshiro(s) => {
            enc.write_u8(0);
            for &w in s {
                enc.write_u64(w);
            }
        }
        Backend::Gen5(s) => {
            enc.write_u8(1);
            enc.write_u64(*s);
        }
        Backend::Sodium(key) => {
            enc.write_u8(2);
            enc.write_bytes(key);
        }
    }
    enc.write_opt(trace, |enc, entries| {
        enc.write_var_u32(entries.len() as u32);
        for &(bound, result) in entries {
            enc.write_u32(bound);
            enc.write_u32(result);
        }
    });
}

fn decode_rng(dec: &mut Decoder<'_>) -> Result<BattleRng, CheckpointError> {
    let backend = match dec.read_u8()? {
        0 => Backend::Xoshiro([dec.read_u64()?, dec.read_u64()?, dec.read_u64()?, dec.read_u64()?]),
        1 => Backend::Gen5(dec.read_u64()?),
        2 => {
            let b = dec.read_exact(32)?;
            let mut key = [0u8; 32];
            key.copy_from_slice(b);
            Backend::Sodium(key)
        }
        _ => return Err(CheckpointError::InvalidData("invalid RNG backend")),
    };
    let trace = dec.read_opt(|dec| {
        let len = dec.read_len(MAX_TRACE_ENTRIES)?;
        // Each entry is 8 bytes; ensure we never allocate beyond remaining input.
        if len > dec.remaining() / 8 {
            return Err(CheckpointError::Truncated);
        }
        let mut v = Vec::with_capacity(len);
        for _ in 0..len {
            v.push((dec.read_u32()?, dec.read_u32()?));
        }
        Ok(v)
    })?;
    Ok(BattleRng::from_checkpoint_parts(backend, trace))
}

// ---------------------------------------------------------------------------
// Requests, Choices, BattleResult.

fn encode_request(enc: &mut Encoder, req: Request) {
    match req {
        Request::Wait => enc.write_u8(0),
        Request::TeamPreview { bring } => {
            enc.write_u8(1);
            enc.write_u8(bring);
        }
        Request::Move => enc.write_u8(2),
        Request::ForceSwitch { slots } => {
            enc.write_u8(3);
            for s in slots {
                enc.write_bool(s);
            }
        }
    }
}

fn decode_request(dec: &mut Decoder<'_>) -> Result<Request, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(Request::Wait),
        1 => {
            let bring = dec.read_u8()?;
            if bring == 0 || (bring as usize) > MAX_TEAM {
                return Err(CheckpointError::InvalidData("invalid Request::TeamPreview bring"));
            }
            Ok(Request::TeamPreview { bring })
        }
        2 => Ok(Request::Move),
        3 => Ok(Request::ForceSwitch { slots: [dec.read_bool()?, dec.read_bool()?] }),
        _ => Err(CheckpointError::InvalidData("invalid Request")),
    }
}

fn encode_target(enc: &mut Encoder, t: Target) {
    match t {
        Target::Foe(n) => {
            enc.write_u8(0);
            enc.write_u8(n);
        }
        Target::Ally(n) => {
            enc.write_u8(1);
            enc.write_u8(n);
        }
    }
}

fn decode_target(dec: &mut Decoder<'_>) -> Result<Target, CheckpointError> {
    let tag = dec.read_u8()?;
    let n = dec.read_u8()?;
    if (n as usize) >= MAX_ACTIVE {
        return Err(CheckpointError::InvalidData("Target slot out of range"));
    }
    match tag {
        0 => Ok(Target::Foe(n)),
        1 => Ok(Target::Ally(n)),
        _ => Err(CheckpointError::InvalidData("invalid Target")),
    }
}

fn encode_slot_action(enc: &mut Encoder, a: SlotAction) {
    match a {
        SlotAction::Move { index, target, gimmick } => {
            enc.write_u8(0);
            enc.write_u8(index);
            enc.write_opt(target, encode_target);
            enc.write_opt(gimmick, encode_gimmick);
        }
        SlotAction::Switch(idx) => {
            enc.write_u8(1);
            enc.write_u8(idx);
        }
        SlotAction::Pass => enc.write_u8(2),
    }
}

fn decode_slot_action(dec: &mut Decoder<'_>) -> Result<SlotAction, CheckpointError> {
    match dec.read_u8()? {
        0 => {
            let index = dec.read_u8()?;
            if (index as usize) >= MAX_MOVES {
                return Err(CheckpointError::InvalidData("SlotAction::Move index out of range"));
            }
            let target = dec.read_opt(decode_target)?;
            let gimmick = dec.read_opt(decode_gimmick)?;
            Ok(SlotAction::Move { index, target, gimmick })
        }
        1 => {
            let idx = dec.read_u8()?;
            if (idx as usize) >= MAX_TEAM {
                return Err(CheckpointError::InvalidData("SlotAction::Switch index out of range"));
            }
            Ok(SlotAction::Switch(idx))
        }
        2 => Ok(SlotAction::Pass),
        _ => Err(CheckpointError::InvalidData("invalid SlotAction")),
    }
}

fn encode_choice(enc: &mut Encoder, c: Choice) {
    match c {
        Choice::Team(order) => {
            enc.write_u8(0);
            enc.write_u8(order.len() as u8);
            for &idx in order.iter() {
                enc.write_u8(idx);
            }
        }
        Choice::Actions(actions) => {
            enc.write_u8(1);
            for a in actions {
                encode_slot_action(enc, a);
            }
        }
    }
}

fn decode_choice(dec: &mut Decoder<'_>) -> Result<Choice, CheckpointError> {
    match dec.read_u8()? {
        0 => {
            let len = dec.read_u8()? as usize;
            if len > MAX_TEAM {
                return Err(CheckpointError::InvalidData("TeamOrder too long"));
            }
            let mut order = TeamOrder::new();
            let mut seen = 0u8;
            for _ in 0..len {
                let idx = dec.read_u8()?;
                if (idx as usize) >= MAX_TEAM || (seen & (1 << idx)) != 0 {
                    return Err(CheckpointError::InvalidData("invalid or duplicate TeamOrder index"));
                }
                seen |= 1 << idx;
                order.push(idx);
            }
            Ok(Choice::Team(order))
        }
        1 => Ok(Choice::Actions([decode_slot_action(dec)?, decode_slot_action(dec)?])),
        _ => Err(CheckpointError::InvalidData("invalid Choice")),
    }
}

fn encode_battle_result(enc: &mut Encoder, r: BattleResult) {
    let BattleResult { winner, reason, turns } = r;
    enc.write_opt(winner, encode_side_id);
    enc.write_u8(match reason {
        EndReason::AllFainted => 0,
        EndReason::TurnLimit => 1,
        EndReason::Forfeit => 2,
        EndReason::EndlessBattle => 3,
    });
    enc.write_u16(turns);
}

fn decode_battle_result(dec: &mut Decoder<'_>) -> Result<BattleResult, CheckpointError> {
    let winner = dec.read_opt(decode_side_id)?;
    let reason = match dec.read_u8()? {
        0 => EndReason::AllFainted,
        1 => EndReason::TurnLimit,
        2 => EndReason::Forfeit,
        3 => EndReason::EndlessBattle,
        _ => return Err(CheckpointError::InvalidData("invalid EndReason")),
    };
    let turns = dec.read_u16()?;
    Ok(BattleResult { winner, reason, turns })
}

// ---------------------------------------------------------------------------
// BattleState, SideState, PokemonState, FieldState.

fn encode_stats_u16(enc: &mut Encoder, s: Stats<u16>) {
    for v in s.0 {
        enc.write_u16(v);
    }
}

fn decode_stats_u16(dec: &mut Decoder<'_>) -> Result<Stats<u16>, CheckpointError> {
    Ok(Stats([dec.read_u16()?, dec.read_u16()?, dec.read_u16()?, dec.read_u16()?, dec.read_u16()?, dec.read_u16()?]))
}

fn encode_stats_u8(enc: &mut Encoder, s: Stats<u8>) {
    enc.write_bytes(&s.0);
}

fn decode_stats_u8(dec: &mut Decoder<'_>) -> Result<Stats<u8>, CheckpointError> {
    let b = dec.read_exact(6)?;
    Ok(Stats([b[0], b[1], b[2], b[3], b[4], b[5]]))
}

fn encode_boosts(enc: &mut Encoder, b: Boosts) {
    let Boosts { atk, def, spa, spd, spe, accuracy, evasion } = b;
    enc.write_i8(atk);
    enc.write_i8(def);
    enc.write_i8(spa);
    enc.write_i8(spd);
    enc.write_i8(spe);
    enc.write_i8(accuracy);
    enc.write_i8(evasion);
}

fn decode_boosts(dec: &mut Decoder<'_>) -> Result<Boosts, CheckpointError> {
    let mut read_stage = || -> Result<i8, CheckpointError> {
        let v = dec.read_i8()?;
        if !(-6..=6).contains(&v) {
            return Err(CheckpointError::InvalidData("stat stage out of -6..=6"));
        }
        Ok(v)
    };
    Ok(Boosts {
        atk: read_stage()?,
        def: read_stage()?,
        spa: read_stage()?,
        spd: read_stage()?,
        spe: read_stage()?,
        accuracy: read_stage()?,
        evasion: read_stage()?,
    })
}

fn encode_move_slot(enc: &mut Encoder, m: MoveSlot) {
    let MoveSlot { id, pp, max_pp, disabled, target } = m;
    encode_move_id(enc, id);
    enc.write_u8(pp);
    enc.write_u8(max_pp);
    enc.write_bool(disabled);
    enc.write_opt(target, encode_move_target);
}

fn decode_move_slot(dec: &mut Decoder<'_>, dex: &Dex) -> Result<MoveSlot, CheckpointError> {
    let id = decode_move_id(dec, dex)?;
    let pp = dec.read_u8()?;
    let max_pp = dec.read_u8()?;
    let disabled = dec.read_bool()?;
    let target = dec.read_opt(decode_move_target)?;
    Ok(MoveSlot { id, pp, max_pp, disabled, target })
}

fn encode_volatiles(enc: &mut Encoder, v: Volatiles) {
    let (bits, order) = v.checkpoint_parts();
    enc.write_u128(bits);
    enc.write_u8(order.len() as u8);
    enc.write_bytes(order);
}

fn decode_volatiles(dec: &mut Decoder<'_>) -> Result<Volatiles, CheckpointError> {
    let bits = dec.read_u128()?;
    if bits & !Volatiles::ALL != 0 {
        return Err(CheckpointError::InvalidData("unknown bit set in Volatiles"));
    }
    let len = dec.read_u8()? as usize;
    if len > ORDER_CAPACITY {
        return Err(CheckpointError::InvalidData("Volatiles order too long"));
    }
    let mut order = StackVec::<u8, ORDER_CAPACITY>::new();
    let mut seen = 0u128;
    for _ in 0..len {
        let bit_idx = dec.read_u8()?;
        if bit_idx >= 128 {
            return Err(CheckpointError::InvalidData("Volatiles bit index >= 128"));
        }
        let flag = 1u128 << bit_idx;
        if flag & Volatiles::ALL == 0 || seen & flag != 0 {
            return Err(CheckpointError::InvalidData("invalid or duplicate bit in Volatiles order"));
        }
        seen |= flag;
        order.push(bit_idx);
    }
    if seen != bits {
        return Err(CheckpointError::InvalidData("Volatiles bits and order mismatch"));
    }
    Ok(Volatiles::from_checkpoint_parts(bits, order))
}

fn encode_side_mon_id(enc: &mut Encoder, pair: (SideId, u8)) {
    encode_side_id(enc, pair.0);
    enc.write_u8(pair.1);
}

fn decode_side_mon_id(dec: &mut Decoder<'_>) -> Result<(SideId, u8), CheckpointError> {
    let side = decode_side_id(dec)?;
    let id = dec.read_u8()?;
    if (id as usize) >= MAX_TEAM {
        return Err(CheckpointError::InvalidData("mon id out of range"));
    }
    Ok((side, id))
}

/// `trapped_by`, which also holds No Retreat's "linked to no Pokémon" id.
fn decode_trapper(dec: &mut Decoder<'_>) -> Result<(SideId, u8), CheckpointError> {
    let side = decode_side_id(dec)?;
    let id = dec.read_u8()?;
    if (side, id) != resolve::NOT_LINKED && (id as usize) >= MAX_TEAM {
        return Err(CheckpointError::InvalidData("trapper id out of range"));
    }
    Ok((side, id))
}

fn encode_ability_state(enc: &mut Encoder, a: &AbilityState) {
    let AbilityState {
        ending,
        unnerved,
        fallen,
        busted,
        seek,
        embodied,
        resisted,
        slow_start,
        choice_lock,
        checked,
        type_changed,
        opportunist,
        gluttony,
        berry_weaken,
        cud_chew_berry,
        cud_chew_counter,
    } = a;
    enc.write_bool(*ending);
    enc.write_bool(*unnerved);
    enc.write_u8(*fallen);
    enc.write_bool(*busted);
    enc.write_bool(*seek);
    enc.write_bool(*embodied);
    enc.write_bool(*resisted);
    enc.write_u8(*slow_start);
    enc.write_opt(*choice_lock, encode_move_id);
    enc.write_opt(*checked, Encoder::write_bool);
    enc.write_bool(*type_changed);
    enc.write_opt(*opportunist, encode_stat_boosts);
    enc.write_bool(*gluttony);
    enc.write_bool(*berry_weaken);
    enc.write_opt(*cud_chew_berry, encode_item_id);
    enc.write_u8(*cud_chew_counter);
}

fn decode_ability_state(dec: &mut Decoder<'_>, dex: &Dex) -> Result<AbilityState, CheckpointError> {
    let ending = dec.read_bool()?;
    let unnerved = dec.read_bool()?;
    let fallen = dec.read_u8()?;
    let busted = dec.read_bool()?;
    let seek = dec.read_bool()?;
    let embodied = dec.read_bool()?;
    let resisted = dec.read_bool()?;
    let slow_start = dec.read_u8()?;
    let choice_lock = dec.read_opt(|dec| decode_move_id(dec, dex))?;
    let checked = dec.read_opt(Decoder::read_bool)?;
    let type_changed = dec.read_bool()?;
    let opportunist = dec.read_opt(decode_stat_boosts)?;
    let gluttony = dec.read_bool()?;
    let berry_weaken = dec.read_bool()?;
    let cud_chew_berry = dec.read_opt(|dec| decode_item_id(dec, dex))?;
    let cud_chew_counter = dec.read_u8()?;
    Ok(AbilityState {
        ending,
        unnerved,
        fallen,
        busted,
        seek,
        embodied,
        resisted,
        slow_start,
        choice_lock,
        checked,
        type_changed,
        opportunist,
        gluttony,
        berry_weaken,
        cud_chew_berry,
        cud_chew_counter,
    })
}

fn encode_item_state(enc: &mut Encoder, it: &ItemState) {
    let ItemState {
        umbrella_inactive,
        white_herb,
        eject,
        mirror_herb_ready,
        mirror_herb_boosts,
        mirror_herb_keys,
        booster_started,
    } = it;
    enc.write_bool(*umbrella_inactive);
    enc.write_u8(*white_herb);
    enc.write_bool(*eject);
    enc.write_bool(*mirror_herb_ready);
    encode_stat_boosts(enc, *mirror_herb_boosts);
    enc.write_u8(*mirror_herb_keys);
    enc.write_bool(*booster_started);
}

fn decode_item_state(dec: &mut Decoder<'_>) -> Result<ItemState, CheckpointError> {
    let umbrella_inactive = dec.read_bool()?;
    let white_herb = dec.read_u8()?;
    let eject = dec.read_bool()?;
    let mirror_herb_ready = dec.read_bool()?;
    let mirror_herb_boosts = decode_stat_boosts(dec)?;
    let mirror_herb_keys = dec.read_u8()?;
    let booster_started = dec.read_bool()?;
    Ok(ItemState {
        umbrella_inactive,
        white_herb,
        eject,
        mirror_herb_ready,
        mirror_herb_boosts,
        mirror_herb_keys,
        booster_started,
    })
}

fn encode_transform_base(enc: &mut Encoder, tb: &TransformBase) {
    let TransformBase { species, own_species, moves, stats, types, base_types } = tb;
    encode_species_id(enc, *species);
    encode_species_id(enc, *own_species);
    enc.write_u8(moves.len() as u8);
    for &m in moves.iter() {
        encode_move_slot(enc, m);
    }
    encode_stats_u16(enc, *stats);
    encode_type_set(enc, *types);
    encode_type_set(enc, *base_types);
}

fn decode_transform_base(dec: &mut Decoder<'_>, dex: &Dex) -> Result<TransformBase, CheckpointError> {
    let species = decode_species_id(dec, dex)?;
    let own_species = decode_species_id(dec, dex)?;
    let len = dec.read_u8()? as usize;
    if len > MAX_MOVES {
        return Err(CheckpointError::InvalidData("TransformBase moves too long"));
    }
    let mut moves = StackVec::new();
    for _ in 0..len {
        moves.push(decode_move_slot(dec, dex)?);
    }
    let stats = decode_stats_u16(dec)?;
    let types = decode_type_set(dec)?;
    let base_types = decode_type_set(dec)?;
    Ok(TransformBase { species, own_species, moves, stats, types, base_types })
}

fn encode_move_result(enc: &mut Encoder, r: MoveResult) {
    enc.write_u8(match r {
        MoveResult::Undefined => 0,
        MoveResult::Null => 1,
        MoveResult::Failed => 2,
        MoveResult::Succeeded => 3,
    });
}

fn decode_move_result(dec: &mut Decoder<'_>) -> Result<MoveResult, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(MoveResult::Undefined),
        1 => Ok(MoveResult::Null),
        2 => Ok(MoveResult::Failed),
        3 => Ok(MoveResult::Succeeded),
        _ => Err(CheckpointError::InvalidData("invalid MoveResult")),
    }
}

fn encode_volatile_counters(enc: &mut Encoder, c: &VolatileCounters) {
    let VolatileCounters {
        confusion,
        must_recharge,
        taunt,
        encore,
        encore_move,
        disable,
        disable_move,
        fury_cutter,
        fury_cutter_duration,
        hurt_this_turn,
        stats_lowered_this_turn,
        damaged_by,
        settled,
        move_this_turn,
        move_last_turn,
        times_attacked,
        two_turn,
        charge_move,
        charging,
        charge_target_loc,
        locked_move,
        locked_true_duration,
        locked_move_id,
        uproar,
        rollout,
        rollout_hits,
        priority_charge,
        lost_focus,
        counter_slot,
        counter_damage,
        mirror_coat_slot,
        mirror_coat_damage,
        substitute_hp_halves,
        partially_trapped,
        partially_trapped_move,
        partially_trapped_by,
        trapped_by,
        leech_seed_slot,
        yawn,
        yawn_source,
        perish_song,
        attract_by,
        syrup_bomb,
        syrup_bomb_by,
        octolock_by,
        throat_chop,
        heal_block,
        magnet_rise,
        destiny_bond_ko_by,
        types,
        added_type,
        apparent_types,
        type_unknown,
        attacked_by,
        last_move_used,
        stockpile_layers,
        stockpile_def,
        stockpile_spd,
        dragon_cheer_dragon,
        lock_on,
        lock_on_turns,
        sparkling_aria,
        stats_raised_this_turn,
        helping_hand,
        redirect_order,
        ally_switch,
        ally_switch_counter,
        transform,
        mimic_slot,
        mimic_original,
        apparent_type_stale,
        tera_apparent,
        ability_order,
        item_order,
        choice_lock,
        ability_state,
        item_state,
        hurt_hp,
        bound_divisor,
        metronome_move,
        metronome_count,
        paradox_stat,
        paradox_booster,
        commanded_by,
        micle_berry,
        gem,
    } = c;

    enc.write_u8(*confusion);
    enc.write_u8(*must_recharge);
    enc.write_u8(*taunt);
    enc.write_u8(*encore);
    encode_move_id(enc, *encore_move);
    enc.write_u8(*disable);
    encode_move_id(enc, *disable_move);
    enc.write_u8(*fury_cutter);
    enc.write_u8(*fury_cutter_duration);
    enc.write_bool(*hurt_this_turn);
    enc.write_bool(*stats_lowered_this_turn);
    enc.write_u16(*damaged_by);
    enc.write_bool(*settled);
    encode_move_result(enc, *move_this_turn);
    encode_move_result(enc, *move_last_turn);
    enc.write_u8(*times_attacked);
    enc.write_u8(*two_turn);
    encode_move_id(enc, *charge_move);
    enc.write_u8(*charging);
    enc.write_i8(*charge_target_loc);
    enc.write_u8(*locked_move);
    enc.write_u8(*locked_true_duration);
    encode_move_id(enc, *locked_move_id);
    enc.write_u8(*uproar);
    enc.write_u8(*rollout);
    enc.write_u8(*rollout_hits);
    encode_move_id(enc, *priority_charge);
    enc.write_bool(*lost_focus);
    enc.write_opt(*counter_slot, encode_position);
    enc.write_u16(*counter_damage);
    enc.write_opt(*mirror_coat_slot, encode_position);
    enc.write_u16(*mirror_coat_damage);
    enc.write_u16(*substitute_hp_halves);
    enc.write_u8(*partially_trapped);
    encode_move_id(enc, *partially_trapped_move);
    encode_side_mon_id(enc, *partially_trapped_by);
    encode_side_mon_id(enc, *trapped_by);
    encode_position(enc, *leech_seed_slot);
    enc.write_u8(*yawn);
    encode_position(enc, *yawn_source);
    enc.write_u8(*perish_song);
    encode_side_mon_id(enc, *attract_by);
    enc.write_u8(*syrup_bomb);
    encode_side_mon_id(enc, *syrup_bomb_by);
    encode_side_mon_id(enc, *octolock_by);
    enc.write_u8(*throat_chop);
    enc.write_u8(*heal_block);
    enc.write_u8(*magnet_rise);
    enc.write_opt(*destiny_bond_ko_by, encode_side_mon_id);
    enc.write_opt(*types, encode_type_set);
    enc.write_opt(*added_type, encode_type);
    enc.write_opt(*apparent_types, encode_type_set);
    enc.write_bool(*type_unknown);
    enc.write_u16(*attacked_by);
    enc.write_opt(*last_move_used, |enc, (m, t)| {
        encode_move_id(enc, m);
        encode_type(enc, t);
    });
    enc.write_u8(*stockpile_layers);
    enc.write_i8(*stockpile_def);
    enc.write_i8(*stockpile_spd);
    enc.write_bool(*dragon_cheer_dragon);
    enc.write_opt(*lock_on, encode_side_mon_id);
    enc.write_u8(*lock_on_turns);
    enc.write_bool(*sparkling_aria);
    enc.write_bool(*stats_raised_this_turn);
    enc.write_u8(*helping_hand);
    enc.write_u8(*redirect_order);
    enc.write_u8(*ally_switch);
    enc.write_u16(*ally_switch_counter);
    enc.write_opt(transform.as_ref(), encode_transform_base);
    enc.write_u8(*mimic_slot);
    encode_move_slot(enc, *mimic_original);
    enc.write_bool(*apparent_type_stale);
    enc.write_bool(*tera_apparent);
    enc.write_u16(*ability_order);
    enc.write_u16(*item_order);
    encode_move_id(enc, *choice_lock);
    encode_ability_state(enc, ability_state);
    encode_item_state(enc, item_state);
    enc.write_u16(*hurt_hp);
    enc.write_u8(*bound_divisor);
    enc.write_opt(*metronome_move, encode_move_id);
    enc.write_u8(*metronome_count);
    enc.write_u8(*paradox_stat);
    enc.write_bool(*paradox_booster);
    enc.write_opt(*commanded_by, Encoder::write_u8);
    enc.write_u8(*micle_berry);
    enc.write_u8(*gem);
}

fn decode_volatile_counters(dec: &mut Decoder<'_>, dex: &Dex) -> Result<VolatileCounters, CheckpointError> {
    let confusion = dec.read_u8()?;
    let must_recharge = dec.read_u8()?;
    let taunt = dec.read_u8()?;
    let encore = dec.read_u8()?;
    let encore_move = decode_move_id(dec, dex)?;
    let disable = dec.read_u8()?;
    let disable_move = decode_move_id(dec, dex)?;
    let fury_cutter = dec.read_u8()?;
    let fury_cutter_duration = dec.read_u8()?;
    let hurt_this_turn = dec.read_bool()?;
    let stats_lowered_this_turn = dec.read_bool()?;
    let damaged_by = dec.read_u16()?;
    let settled = dec.read_bool()?;
    let move_this_turn = decode_move_result(dec)?;
    let move_last_turn = decode_move_result(dec)?;
    let times_attacked = dec.read_u8()?;
    let two_turn = dec.read_u8()?;
    let charge_move = decode_move_id(dec, dex)?;
    let charging = dec.read_u8()?;
    let charge_target_loc = dec.read_i8()?;
    let locked_move = dec.read_u8()?;
    let locked_true_duration = dec.read_u8()?;
    let locked_move_id = decode_move_id(dec, dex)?;
    let uproar = dec.read_u8()?;
    let rollout = dec.read_u8()?;
    let rollout_hits = dec.read_u8()?;
    let priority_charge = decode_move_id(dec, dex)?;
    let lost_focus = dec.read_bool()?;
    let counter_slot = dec.read_opt(decode_position)?;
    let counter_damage = dec.read_u16()?;
    let mirror_coat_slot = dec.read_opt(decode_position)?;
    let mirror_coat_damage = dec.read_u16()?;
    let substitute_hp_halves = dec.read_u16()?;
    let partially_trapped = dec.read_u8()?;
    let partially_trapped_move = decode_move_id(dec, dex)?;
    let partially_trapped_by = decode_side_mon_id(dec)?;
    let trapped_by = decode_trapper(dec)?;
    let leech_seed_slot = decode_position(dec)?;
    let yawn = dec.read_u8()?;
    let yawn_source = decode_position(dec)?;
    let perish_song = dec.read_u8()?;
    let attract_by = decode_side_mon_id(dec)?;
    let syrup_bomb = dec.read_u8()?;
    let syrup_bomb_by = decode_side_mon_id(dec)?;
    let octolock_by = decode_side_mon_id(dec)?;
    let throat_chop = dec.read_u8()?;
    let heal_block = dec.read_u8()?;
    let magnet_rise = dec.read_u8()?;
    let destiny_bond_ko_by = dec.read_opt(decode_side_mon_id)?;
    let types = dec.read_opt(decode_type_set)?;
    let added_type = dec.read_opt(decode_type)?;
    let apparent_types = dec.read_opt(decode_type_set)?;
    let type_unknown = dec.read_bool()?;
    let attacked_by = dec.read_u16()?;
    let last_move_used = dec.read_opt(|dec| Ok((decode_move_id(dec, dex)?, decode_type(dec)?)))?;
    let stockpile_layers = dec.read_u8()?;
    let stockpile_def = dec.read_i8()?;
    let stockpile_spd = dec.read_i8()?;
    let dragon_cheer_dragon = dec.read_bool()?;
    let lock_on = dec.read_opt(decode_side_mon_id)?;
    let lock_on_turns = dec.read_u8()?;
    let sparkling_aria = dec.read_bool()?;
    let stats_raised_this_turn = dec.read_bool()?;
    let helping_hand = dec.read_u8()?;
    let redirect_order = dec.read_u8()?;
    let ally_switch = dec.read_u8()?;
    let ally_switch_counter = dec.read_u16()?;
    let transform = dec.read_opt(|dec| decode_transform_base(dec, dex))?;
    let mimic_slot = dec.read_u8()?;
    if (mimic_slot as usize) >= MAX_MOVES {
        return Err(CheckpointError::InvalidData("mimic_slot out of range"));
    }
    let mimic_original = decode_move_slot(dec, dex)?;
    let apparent_type_stale = dec.read_bool()?;
    let tera_apparent = dec.read_bool()?;
    let ability_order = dec.read_u16()?;
    let item_order = dec.read_u16()?;
    let choice_lock = decode_move_id(dec, dex)?;
    let ability_state = decode_ability_state(dec, dex)?;
    let item_state = decode_item_state(dec)?;
    let hurt_hp = dec.read_u16()?;
    let bound_divisor = dec.read_u8()?;
    let metronome_move = dec.read_opt(|dec| decode_move_id(dec, dex))?;
    let metronome_count = dec.read_u8()?;
    let paradox_stat = dec.read_u8()?;
    if paradox_stat >= 5 {
        return Err(CheckpointError::InvalidData("paradox_stat out of range"));
    }
    let paradox_booster = dec.read_bool()?;
    let commanded_by = dec.read_opt(|dec| {
        let id = dec.read_u8()?;
        if (id as usize) >= MAX_TEAM {
            return Err(CheckpointError::InvalidData("commanded_by id out of range"));
        }
        Ok(id)
    })?;
    let micle_berry = dec.read_u8()?;
    let gem = dec.read_u8()?;

    Ok(VolatileCounters {
        confusion,
        must_recharge,
        taunt,
        encore,
        encore_move,
        disable,
        disable_move,
        fury_cutter,
        fury_cutter_duration,
        hurt_this_turn,
        stats_lowered_this_turn,
        damaged_by,
        settled,
        move_this_turn,
        move_last_turn,
        times_attacked,
        two_turn,
        charge_move,
        charging,
        charge_target_loc,
        locked_move,
        locked_true_duration,
        locked_move_id,
        uproar,
        rollout,
        rollout_hits,
        priority_charge,
        lost_focus,
        counter_slot,
        counter_damage,
        mirror_coat_slot,
        mirror_coat_damage,
        substitute_hp_halves,
        partially_trapped,
        partially_trapped_move,
        partially_trapped_by,
        trapped_by,
        leech_seed_slot,
        yawn,
        yawn_source,
        perish_song,
        attract_by,
        syrup_bomb,
        syrup_bomb_by,
        octolock_by,
        throat_chop,
        heal_block,
        magnet_rise,
        destiny_bond_ko_by,
        types,
        added_type,
        apparent_types,
        type_unknown,
        attacked_by,
        last_move_used,
        stockpile_layers,
        stockpile_def,
        stockpile_spd,
        dragon_cheer_dragon,
        lock_on,
        lock_on_turns,
        sparkling_aria,
        stats_raised_this_turn,
        helping_hand,
        redirect_order,
        ally_switch,
        ally_switch_counter,
        transform,
        mimic_slot,
        mimic_original,
        apparent_type_stale,
        tera_apparent,
        ability_order,
        item_order,
        choice_lock,
        ability_state,
        item_state,
        hurt_hp,
        bound_divisor,
        metronome_move,
        metronome_count,
        paradox_stat,
        paradox_booster,
        commanded_by,
        micle_berry,
        gem,
    })
}

fn encode_move_record(enc: &mut Encoder, r: &MoveRecord) {
    let MoveRecord { times_attacked, damaged_by, hit_targets, used_moves, base_used_moves } = r;
    enc.write_u8(*times_attacked);
    enc.write_u8(damaged_by.len() as u8);
    for d in damaged_by.iter() {
        let DamagedBy { side, id, slot, damage, this_turn } = *d;
        encode_side_id(enc, side);
        enc.write_u8(id);
        enc.write_opt(slot, encode_position);
        enc.write_u16(damage);
        enc.write_bool(this_turn);
    }
    enc.write_opt(*hit_targets, Encoder::write_u8);
    enc.write_u8(*used_moves);
    enc.write_u8(*base_used_moves);
}

fn decode_move_record(dec: &mut Decoder<'_>) -> Result<MoveRecord, CheckpointError> {
    let times_attacked = dec.read_u8()?;
    let len = dec.read_u8()? as usize;
    if len > MAX_TEAM {
        return Err(CheckpointError::InvalidData("damaged_by too long"));
    }
    let mut damaged_by = StackVec::new();
    for _ in 0..len {
        let side = decode_side_id(dec)?;
        let id = dec.read_u8()?;
        if (id as usize) >= MAX_TEAM {
            return Err(CheckpointError::InvalidData("DamagedBy id out of range"));
        }
        let slot = dec.read_opt(decode_position)?;
        let damage = dec.read_u16()?;
        let this_turn = dec.read_bool()?;
        damaged_by.push(DamagedBy { side, id, slot, damage, this_turn });
    }
    let hit_targets = dec.read_opt(Decoder::read_u8)?;
    let used_moves = dec.read_u8()?;
    let base_used_moves = dec.read_u8()?;
    Ok(MoveRecord { times_attacked, damaged_by, hit_targets, used_moves, base_used_moves })
}

fn encode_switch_flag(enc: &mut Encoder, f: SwitchFlag) {
    match f {
        SwitchFlag::None => enc.write_u8(0),
        SwitchFlag::Fainted => enc.write_u8(1),
        SwitchFlag::Move(m) => {
            enc.write_u8(2);
            encode_move_id(enc, m);
        }
        SwitchFlag::True => enc.write_u8(3),
    }
}

fn decode_switch_flag(dec: &mut Decoder<'_>, dex: &Dex) -> Result<SwitchFlag, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(SwitchFlag::None),
        1 => Ok(SwitchFlag::Fainted),
        2 => Ok(SwitchFlag::Move(decode_move_id(dec, dex)?)),
        3 => Ok(SwitchFlag::True),
        _ => Err(CheckpointError::InvalidData("invalid SwitchFlag")),
    }
}

fn encode_pokemon(enc: &mut Encoder, mon: &PokemonState) {
    let PokemonState {
        id,
        species,
        level,
        base_types,
        species_types,
        types,
        tera_type,
        terastallized,
        stellar_boosted,
        tera_blocked,
        ability,
        item,
        stats,
        set_stats,
        evs,
        ivs,
        nature,
        hp,
        status,
        sleep_source_ally,
        boosts,
        moves,
        volatiles,
        volatile_counters,
        record,
        protect_counter,
        stall_turns,
        active_turns,
        last_move,
        last_move_target,
        last_move_target_loc,
        active_move_actions,
        speed,
        switch_flag,
        force_switch_flag,
        skip_before_switch_out,
        base_species,
        base_ability,
        last_item,
        used_item_this_turn,
        ate_berry,
        trapped,
        trap_released,
        effect_disabled,
        sword_boost,
        shield_boost,
        syrup_triggered,
        show_cure,
        hero_message_displayed,
        bond_triggered,
        illusion,
        illusion_apparent,
        being_called_back,
        set_species,
        set_ability,
        forme_regression,
        prankster_boosted,
        can_mega_evo,
        endless,
        gender,
    } = mon;

    enc.write_u8(*id);
    encode_species_id(enc, *species);
    enc.write_u8(*level);
    encode_type_set(enc, *base_types);
    encode_type_set(enc, *species_types);
    encode_type_set(enc, *types);
    encode_type(enc, *tera_type);
    enc.write_bool(*terastallized);
    enc.write_u32(*stellar_boosted);
    enc.write_bool(*tera_blocked);
    encode_ability_id(enc, *ability);
    enc.write_opt(*item, encode_item_id);
    encode_stats_u16(enc, *stats);
    encode_stats_u16(enc, *set_stats);
    encode_stats_u8(enc, *evs);
    encode_stats_u8(enc, *ivs);
    encode_nature(enc, *nature);
    enc.write_u16(*hp);
    encode_status(enc, *status);
    enc.write_bool(*sleep_source_ally);
    encode_boosts(enc, *boosts);
    enc.write_u8(moves.len() as u8);
    for &m in moves.iter() {
        encode_move_slot(enc, m);
    }
    encode_volatiles(enc, *volatiles);
    encode_volatile_counters(enc, volatile_counters);
    encode_move_record(enc, record);
    enc.write_u8(*protect_counter);
    enc.write_u8(*stall_turns);
    enc.write_u16(*active_turns);
    enc.write_opt(*last_move, encode_move_id);
    enc.write_opt(*last_move_target, encode_move_target);
    enc.write_i8(*last_move_target_loc);
    enc.write_u8(*active_move_actions);
    enc.write_i32(*speed);
    encode_switch_flag(enc, *switch_flag);
    enc.write_bool(*force_switch_flag);
    enc.write_bool(*skip_before_switch_out);
    encode_species_id(enc, *base_species);
    encode_ability_id(enc, *base_ability);
    enc.write_opt(*last_item, encode_item_id);
    enc.write_bool(*used_item_this_turn);
    enc.write_bool(*ate_berry);
    enc.write_bool(*trapped);
    enc.write_bool(*trap_released);
    enc.write_u8(*effect_disabled);
    enc.write_bool(*sword_boost);
    enc.write_bool(*shield_boost);
    enc.write_bool(*syrup_triggered);
    enc.write_opt(*show_cure, Encoder::write_bool);
    enc.write_bool(*hero_message_displayed);
    enc.write_bool(*bond_triggered);
    enc.write_opt(*illusion, Encoder::write_u8);
    enc.write_opt(*illusion_apparent, encode_type_set);
    enc.write_bool(*being_called_back);
    encode_species_id(enc, *set_species);
    encode_ability_id(enc, *set_ability);
    enc.write_opt(*forme_regression, encode_species_id);
    enc.write_bool(*prankster_boosted);
    enc.write_opt(*can_mega_evo, encode_species_id);
    enc.write_u8(endless.raw());
    encode_gender(enc, *gender);
}

fn decode_pokemon(dec: &mut Decoder<'_>, dex: &Dex) -> Result<PokemonState, CheckpointError> {
    let id = dec.read_u8()?;
    if (id as usize) >= MAX_TEAM {
        return Err(CheckpointError::InvalidData("PokemonState id out of range"));
    }
    let species = decode_species_id(dec, dex)?;
    let level = dec.read_u8()?;
    if !(1..=100).contains(&level) {
        return Err(CheckpointError::InvalidData("PokemonState level out of 1..=100"));
    }
    let base_types = decode_type_set(dec)?;
    let species_types = decode_type_set(dec)?;
    let types = decode_type_set(dec)?;
    let tera_type = decode_type(dec)?;
    let terastallized = dec.read_bool()?;
    let stellar_boosted = dec.read_u32()?;
    let tera_blocked = dec.read_bool()?;
    let ability = decode_ability_id(dec, dex)?;
    let item = dec.read_opt(|dec| decode_item_id(dec, dex))?;
    let stats = decode_stats_u16(dec)?;
    let set_stats = decode_stats_u16(dec)?;
    // Max HP is the same in both: every forme change writes the two.
    if stats.0[0] == 0 || set_stats.0[0] != stats.0[0] {
        return Err(CheckpointError::InvalidData("PokemonState max HP is zero or inconsistent"));
    }
    // Far above any real stat, and low enough that stat arithmetic can't overflow.
    if stats.0.iter().chain(&set_stats.0).any(|&v| v > MAX_STAT) {
        return Err(CheckpointError::InvalidData("PokemonState stat out of range"));
    }
    let evs = decode_stats_u8(dec)?;
    let ivs = decode_stats_u8(dec)?;
    let nature = decode_nature(dec)?;
    let hp = dec.read_u16()?;
    if hp > stats.0[0] {
        return Err(CheckpointError::InvalidData("PokemonState hp exceeds max HP"));
    }
    let status = decode_status(dec)?;
    let sleep_source_ally = dec.read_bool()?;
    let boosts = decode_boosts(dec)?;
    let move_len = dec.read_u8()? as usize;
    if move_len > MAX_MOVES {
        return Err(CheckpointError::InvalidData("PokemonState moves too long"));
    }
    let mut moves = StackVec::new();
    for _ in 0..move_len {
        moves.push(decode_move_slot(dec, dex)?);
    }
    let volatiles = decode_volatiles(dec)?;
    let volatile_counters = decode_volatile_counters(dec, dex)?;
    let record = decode_move_record(dec)?;
    let protect_counter = dec.read_u8()?;
    let stall_turns = dec.read_u8()?;
    let active_turns = dec.read_u16()?;
    let last_move = dec.read_opt(|dec| decode_move_id(dec, dex))?;
    let last_move_target = dec.read_opt(decode_move_target)?;
    let last_move_target_loc = dec.read_i8()?;
    let active_move_actions = dec.read_u8()?;
    let speed = dec.read_i32()?;
    let switch_flag = decode_switch_flag(dec, dex)?;
    let force_switch_flag = dec.read_bool()?;
    let skip_before_switch_out = dec.read_bool()?;
    let base_species = decode_species_id(dec, dex)?;
    let base_ability = decode_ability_id(dec, dex)?;
    let last_item = dec.read_opt(|dec| decode_item_id(dec, dex))?;
    let used_item_this_turn = dec.read_bool()?;
    let ate_berry = dec.read_bool()?;
    let trapped = dec.read_bool()?;
    let trap_released = dec.read_bool()?;
    let effect_disabled = dec.read_u8()?;
    let sword_boost = dec.read_bool()?;
    let shield_boost = dec.read_bool()?;
    let syrup_triggered = dec.read_bool()?;
    let show_cure = dec.read_opt(Decoder::read_bool)?;
    let hero_message_displayed = dec.read_bool()?;
    let bond_triggered = dec.read_bool()?;
    let illusion = dec.read_opt(|dec| {
        let idx = dec.read_u8()?;
        if (idx as usize) >= MAX_TEAM {
            return Err(CheckpointError::InvalidData("illusion id out of range"));
        }
        Ok(idx)
    })?;
    let illusion_apparent = dec.read_opt(decode_type_set)?;
    let being_called_back = dec.read_bool()?;
    let set_species = decode_species_id(dec, dex)?;
    let set_ability = decode_ability_id(dec, dex)?;
    let forme_regression = dec.read_opt(|dec| decode_species_id(dec, dex))?;
    let prankster_boosted = dec.read_bool()?;
    let can_mega_evo = dec.read_opt(|dec| decode_species_id(dec, dex))?;
    let endless_raw = dec.read_u8()?;
    if (endless_raw & 3) == 3 || ((endless_raw >> 2) & 3) == 3 || ((endless_raw >> 4) & 3) == 3 {
        return Err(CheckpointError::InvalidData("invalid EndlessState staleness"));
    }
    let endless = EndlessState::from_raw(endless_raw);
    let gender = decode_gender(dec)?;

    Ok(PokemonState {
        id,
        species,
        level,
        base_types,
        species_types,
        types,
        tera_type,
        terastallized,
        stellar_boosted,
        tera_blocked,
        ability,
        item,
        stats,
        set_stats,
        evs,
        ivs,
        nature,
        hp,
        status,
        sleep_source_ally,
        boosts,
        moves,
        volatiles,
        volatile_counters,
        record,
        protect_counter,
        stall_turns,
        active_turns,
        last_move,
        last_move_target,
        last_move_target_loc,
        active_move_actions,
        speed,
        switch_flag,
        force_switch_flag,
        skip_before_switch_out,
        base_species,
        base_ability,
        last_item,
        used_item_this_turn,
        ate_berry,
        trapped,
        trap_released,
        effect_disabled,
        sword_boost,
        shield_boost,
        syrup_triggered,
        show_cure,
        hero_message_displayed,
        bond_triggered,
        illusion,
        illusion_apparent,
        being_called_back,
        set_species,
        set_ability,
        forme_regression,
        prankster_boosted,
        can_mega_evo,
        endless,
        gender,
    })
}

fn encode_slot_conditions(enc: &mut Encoder, sc: &SlotConditions) {
    let SlotConditions { wish, order, targeted } = sc;
    let Wish { starting_turn, hp, wisher, wisher_id } = *wish;
    enc.write_u16(starting_turn);
    enc.write_u16(hp);
    encode_species_id(enc, wisher);
    enc.write_u8(wisher_id);
    enc.write_u8(order.len() as u8);
    for &c in order.iter() {
        encode_slot_condition(enc, c);
    }
    enc.write_u8(*targeted);
}

fn decode_slot_conditions(dec: &mut Decoder<'_>, dex: &Dex) -> Result<SlotConditions, CheckpointError> {
    let starting_turn = dec.read_u16()?;
    let hp = dec.read_u16()?;
    let wisher = decode_species_id(dec, dex)?;
    let wisher_id = dec.read_u8()?;
    if (wisher_id as usize) >= MAX_TEAM {
        return Err(CheckpointError::InvalidData("Wish wisher_id out of range"));
    }
    let len = dec.read_u8()? as usize;
    if len > 5 {
        return Err(CheckpointError::InvalidData("SlotConditions order too long"));
    }
    let mut order = StackVec::new();
    let mut seen = 0u8;
    for _ in 0..len {
        let c = decode_slot_condition(dec)?;
        let bit = 1u8 << (c as u8);
        if seen & bit != 0 {
            return Err(CheckpointError::InvalidData("duplicate SlotCondition"));
        }
        seen |= bit;
        order.push(c);
    }
    let targeted = dec.read_u8()?;
    Ok(SlotConditions { wish: Wish { starting_turn, hp, wisher, wisher_id }, order, targeted })
}

fn encode_side_conditions(enc: &mut Encoder, sc: &SideConditions) {
    let SideConditions {
        tailwind,
        reflect,
        light_screen,
        aurora_veil,
        safeguard,
        mist,
        wide_guard,
        quick_guard,
        stealth_rock,
        spikes,
        toxic_spikes,
        sticky_web,
        fire_pledge,
        grass_pledge,
        water_pledge,
        order,
        slots,
        pledge_combo,
    } = sc;
    enc.write_u8(*tailwind);
    enc.write_u8(*reflect);
    enc.write_u8(*light_screen);
    enc.write_u8(*aurora_veil);
    enc.write_u8(*safeguard);
    enc.write_u8(*mist);
    enc.write_u8(*wide_guard);
    enc.write_u8(*quick_guard);
    enc.write_u8(*stealth_rock);
    enc.write_u8(*spikes);
    enc.write_u8(*toxic_spikes);
    enc.write_u8(*sticky_web);
    enc.write_u8(*fire_pledge);
    enc.write_u8(*grass_pledge);
    enc.write_u8(*water_pledge);
    enc.write_u8(order.len() as u8);
    for &c in order.iter() {
        encode_side_condition(enc, c);
    }
    for s in slots {
        encode_slot_conditions(enc, s);
    }
    enc.write_opt(*pledge_combo, |enc, (id, m)| {
        enc.write_u8(id);
        encode_move_id(enc, m);
    });
}

fn decode_side_conditions(dec: &mut Decoder<'_>, dex: &Dex) -> Result<SideConditions, CheckpointError> {
    let tailwind = dec.read_u8()?;
    let reflect = dec.read_u8()?;
    let light_screen = dec.read_u8()?;
    let aurora_veil = dec.read_u8()?;
    let safeguard = dec.read_u8()?;
    let mist = dec.read_u8()?;
    let wide_guard = dec.read_u8()?;
    let quick_guard = dec.read_u8()?;
    let stealth_rock = dec.read_u8()?;
    let spikes = dec.read_u8()?;
    let toxic_spikes = dec.read_u8()?;
    let sticky_web = dec.read_u8()?;
    let fire_pledge = dec.read_u8()?;
    let grass_pledge = dec.read_u8()?;
    let water_pledge = dec.read_u8()?;
    let len = dec.read_u8()? as usize;
    if len > 16 {
        return Err(CheckpointError::InvalidData("SideConditions order too long"));
    }
    let mut order = StackVec::new();
    let mut seen = 0u16;
    for _ in 0..len {
        let c = decode_side_condition(dec)?;
        let bit = 1u16 << (c as u8);
        if seen & bit != 0 {
            return Err(CheckpointError::InvalidData("duplicate SideCondition"));
        }
        seen |= bit;
        order.push(c);
    }
    let counters = [
        tailwind,
        reflect,
        light_screen,
        aurora_veil,
        safeguard,
        mist,
        wide_guard,
        quick_guard,
        stealth_rock,
        spikes,
        toxic_spikes,
        sticky_web,
        fire_pledge,
        grass_pledge,
        water_pledge,
    ];
    if counters.iter().filter(|&&c| c != 0).count() != order.len() {
        return Err(CheckpointError::InvalidData("SideConditions counters and order mismatch"));
    }
    let slots = [decode_slot_conditions(dec, dex)?, decode_slot_conditions(dec, dex)?];
    let pledge_combo = dec.read_opt(|dec| {
        let id = dec.read_u8()?;
        if (id as usize) >= MAX_TEAM {
            return Err(CheckpointError::InvalidData("pledge_combo id out of range"));
        }
        Ok((id, decode_move_id(dec, dex)?))
    })?;
    Ok(SideConditions {
        tailwind,
        reflect,
        light_screen,
        aurora_veil,
        safeguard,
        mist,
        wide_guard,
        quick_guard,
        stealth_rock,
        spikes,
        toxic_spikes,
        sticky_web,
        fire_pledge,
        grass_pledge,
        water_pledge,
        order,
        slots,
        pledge_combo,
    })
}

fn encode_future_move(enc: &mut Encoder, fm: FutureMove) {
    let FutureMove { move_id, source_side, source_id, ending_turn } = fm;
    encode_move_id(enc, move_id);
    encode_side_id(enc, source_side);
    enc.write_u8(source_id);
    enc.write_u16(ending_turn);
}

fn decode_future_move(dec: &mut Decoder<'_>, dex: &Dex) -> Result<FutureMove, CheckpointError> {
    let move_id = decode_move_id(dec, dex)?;
    let source_side = decode_side_id(dec)?;
    let source_id = dec.read_u8()?;
    if (source_id as usize) >= MAX_TEAM {
        return Err(CheckpointError::InvalidData("FutureMove source_id out of range"));
    }
    let ending_turn = dec.read_u16()?;
    Ok(FutureMove { move_id, source_side, source_id, ending_turn })
}

fn encode_side(enc: &mut Encoder, side: &SideState) {
    let SideState {
        team,
        active,
        conditions,
        gimmicks_used,
        total_fainted,
        fainted_this_turn,
        fainted_last_turn,
        future_moves,
    } = side;
    enc.write_u8(team.len() as u8);
    for mon in team.iter() {
        encode_pokemon(enc, mon);
    }
    for &a in active {
        enc.write_opt(a, Encoder::write_u8);
    }
    encode_side_conditions(enc, conditions);
    encode_gimmicks(enc, *gimmicks_used);
    enc.write_u8(*total_fainted);
    enc.write_bool(*fainted_this_turn);
    enc.write_bool(*fainted_last_turn);
    for &fm in future_moves {
        enc.write_opt(fm, encode_future_move);
    }
}

fn decode_side(dec: &mut Decoder<'_>, dex: &Dex, active_per_side: usize) -> Result<SideState, CheckpointError> {
    let team_len = dec.read_u8()? as usize;
    if team_len == 0 || team_len > MAX_TEAM {
        return Err(CheckpointError::InvalidData("SideState team length out of 1..=6"));
    }
    let mut team = StackVec::new();
    let mut seen_ids = 0u8;
    for _ in 0..team_len {
        let mon = decode_pokemon(dec, dex)?;
        let bit = 1u8 << mon.id;
        if seen_ids & bit != 0 {
            return Err(CheckpointError::InvalidData("duplicate PokemonState id on side"));
        }
        seen_ids |= bit;
        team.push(mon);
    }
    let mut active = [None; MAX_ACTIVE];
    for (slot, dst) in active.iter_mut().enumerate() {
        let val = dec.read_opt(Decoder::read_u8)?;
        if let Some(idx) = val
            && (idx as usize != slot || slot >= team_len || slot >= active_per_side)
        {
            return Err(CheckpointError::InvalidData("SideState active slot invariant violated"));
        }
        *dst = val;
    }
    let conditions = decode_side_conditions(dec, dex)?;
    let gimmicks_used = decode_gimmicks(dec)?;
    let total_fainted = dec.read_u8()?;
    let fainted_this_turn = dec.read_bool()?;
    let fainted_last_turn = dec.read_bool()?;
    let future_moves =
        [dec.read_opt(|dec| decode_future_move(dec, dex))?, dec.read_opt(|dec| decode_future_move(dec, dex))?];
    Ok(SideState {
        team,
        active,
        conditions,
        gimmicks_used,
        total_fainted,
        fainted_this_turn,
        fainted_last_turn,
        future_moves,
    })
}

fn encode_field(enc: &mut Encoder, field: &FieldState) {
    let FieldState {
        weather,
        weather_turns,
        terrain,
        terrain_turns,
        trick_room_turns,
        echoed_voice_turns,
        echoed_voice_multiplier,
        last_successful_move,
        fairy_lock_turns,
        gravity_turns,
        magic_room_turns,
        wonder_room_turns,
        magic_room_source,
        pseudo_order,
        weather_source,
        pseudo_targeted,
        illusion_level_hint,
    } = field;
    enc.write_opt(*weather, encode_weather);
    enc.write_u8(*weather_turns);
    enc.write_opt(*terrain, encode_terrain);
    enc.write_u8(*terrain_turns);
    enc.write_u8(*trick_room_turns);
    enc.write_u8(*echoed_voice_turns);
    enc.write_u8(*echoed_voice_multiplier);
    enc.write_opt(*last_successful_move, encode_move_id);
    enc.write_u8(*fairy_lock_turns);
    enc.write_u8(*gravity_turns);
    enc.write_u8(*magic_room_turns);
    enc.write_u8(*wonder_room_turns);
    enc.write_opt(*magic_room_source, encode_side_mon_id);
    enc.write_u8(pseudo_order.len() as u8);
    for &pw in pseudo_order.iter() {
        encode_pseudo_weather(enc, pw);
    }
    enc.write_opt(*weather_source, encode_side_mon_id);
    enc.write_u8(*pseudo_targeted);
    enc.write_bool(*illusion_level_hint);
}

fn decode_field(dec: &mut Decoder<'_>, dex: &Dex) -> Result<FieldState, CheckpointError> {
    let weather = dec.read_opt(decode_weather)?;
    let weather_turns = dec.read_u8()?;
    let terrain = dec.read_opt(decode_terrain)?;
    let terrain_turns = dec.read_u8()?;
    let trick_room_turns = dec.read_u8()?;
    let echoed_voice_turns = dec.read_u8()?;
    let echoed_voice_multiplier = dec.read_u8()?;
    let last_successful_move = dec.read_opt(|dec| decode_move_id(dec, dex))?;
    let fairy_lock_turns = dec.read_u8()?;
    let gravity_turns = dec.read_u8()?;
    let magic_room_turns = dec.read_u8()?;
    let wonder_room_turns = dec.read_u8()?;
    let magic_room_source = dec.read_opt(decode_side_mon_id)?;
    let len = dec.read_u8()? as usize;
    if len > 6 {
        return Err(CheckpointError::InvalidData("FieldState pseudo_order too long"));
    }
    let mut pseudo_order = StackVec::new();
    let mut seen = 0u8;
    for _ in 0..len {
        let pw = decode_pseudo_weather(dec)?;
        let bit = 1u8 << (pw as u8);
        if seen & bit != 0 {
            return Err(CheckpointError::InvalidData("duplicate PseudoWeather in pseudo_order"));
        }
        seen |= bit;
        pseudo_order.push(pw);
    }
    let weather_source = dec.read_opt(decode_side_mon_id)?;
    let pseudo_targeted = dec.read_u8()?;
    let illusion_level_hint = dec.read_bool()?;
    Ok(FieldState {
        weather,
        weather_turns,
        terrain,
        terrain_turns,
        trick_room_turns,
        echoed_voice_turns,
        echoed_voice_multiplier,
        last_successful_move,
        fairy_lock_turns,
        gravity_turns,
        magic_room_turns,
        wonder_room_turns,
        magic_room_source,
        pseudo_order,
        weather_source,
        pseudo_targeted,
        illusion_level_hint,
    })
}

fn encode_battle_state(enc: &mut Encoder, state: &BattleState) {
    let BattleState { turn, sides, field } = state;
    enc.write_u16(*turn);
    for s in sides {
        encode_side(enc, s);
    }
    encode_field(enc, field);
}

fn decode_battle_state(
    dec: &mut Decoder<'_>,
    dex: &Dex,
    active_per_side: usize,
) -> Result<BattleState, CheckpointError> {
    let turn = dec.read_u16()?;
    let sides = [decode_side(dec, dex, active_per_side)?, decode_side(dec, dex, active_per_side)?];
    let field = decode_field(dec, dex)?;
    Ok(BattleState { turn, sides, field })
}

// ---------------------------------------------------------------------------
// Queue, FaintData, OrderState, MoveState.

fn encode_mon_ref(enc: &mut Encoder, r: MonRef) {
    let MonRef { side, id } = r;
    encode_side_id(enc, side);
    enc.write_u8(id);
}

fn decode_mon_ref(dec: &mut Decoder<'_>) -> Result<MonRef, CheckpointError> {
    let side = decode_side_id(dec)?;
    let id = dec.read_u8()?;
    if (id as usize) >= MAX_TEAM {
        return Err(CheckpointError::InvalidData("MonRef id out of range"));
    }
    Ok(MonRef { side, id })
}

fn encode_action_kind(enc: &mut Encoder, kind: ActionKind) {
    match kind {
        ActionKind::Team { index } => {
            enc.write_u8(0);
            enc.write_u8(index);
        }
        ActionKind::Start => enc.write_u8(1),
        ActionKind::InstaSwitch { target, from } => {
            enc.write_u8(2);
            encode_mon_ref(enc, target);
            enc.write_opt(from, encode_move_id);
        }
        ActionKind::BeforeTurn => enc.write_u8(3),
        ActionKind::RevivalBlessing { target } => {
            enc.write_u8(4);
            encode_mon_ref(enc, target);
        }
        ActionKind::BeforeTurnMove { move_id, target_loc } => {
            enc.write_u8(5);
            encode_move_id(enc, move_id);
            enc.write_i8(target_loc);
        }
        ActionKind::PriorityChargeMove { move_id, target_loc } => {
            enc.write_u8(6);
            encode_move_id(enc, move_id);
            enc.write_i8(target_loc);
        }
        ActionKind::RunSwitch => enc.write_u8(7),
        ActionKind::Switch { target } => {
            enc.write_u8(8);
            encode_mon_ref(enc, target);
        }
        ActionKind::Terastallize => enc.write_u8(9),
        ActionKind::MegaEvo => enc.write_u8(10),
        ActionKind::Move { slot, move_id, target_loc, gimmick } => {
            enc.write_u8(11);
            enc.write_u8(slot);
            encode_move_id(enc, move_id);
            enc.write_i8(target_loc);
            enc.write_opt(gimmick, encode_gimmick);
        }
        ActionKind::Residual => enc.write_u8(12),
    }
}

fn decode_action_kind(dec: &mut Decoder<'_>, dex: &Dex) -> Result<ActionKind, CheckpointError> {
    match dec.read_u8()? {
        0 => {
            let index = dec.read_u8()?;
            if (index as usize) >= MAX_TEAM {
                return Err(CheckpointError::InvalidData("ActionKind::Team index out of range"));
            }
            Ok(ActionKind::Team { index })
        }
        1 => Ok(ActionKind::Start),
        2 => {
            let target = decode_mon_ref(dec)?;
            let from = dec.read_opt(|dec| decode_move_id(dec, dex))?;
            Ok(ActionKind::InstaSwitch { target, from })
        }
        3 => Ok(ActionKind::BeforeTurn),
        4 => Ok(ActionKind::RevivalBlessing { target: decode_mon_ref(dec)? }),
        5 => Ok(ActionKind::BeforeTurnMove { move_id: decode_move_id(dec, dex)?, target_loc: dec.read_i8()? }),
        6 => Ok(ActionKind::PriorityChargeMove { move_id: decode_move_id(dec, dex)?, target_loc: dec.read_i8()? }),
        7 => Ok(ActionKind::RunSwitch),
        8 => Ok(ActionKind::Switch { target: decode_mon_ref(dec)? }),
        9 => Ok(ActionKind::Terastallize),
        10 => Ok(ActionKind::MegaEvo),
        11 => {
            let slot = dec.read_u8()?;
            if (slot as usize) >= MAX_MOVES {
                return Err(CheckpointError::InvalidData("ActionKind::Move slot out of range"));
            }
            let move_id = decode_action_move_id(dec, dex)?;
            let target_loc = dec.read_i8()?;
            let gimmick = dec.read_opt(decode_gimmick)?;
            Ok(ActionKind::Move { slot, move_id, target_loc, gimmick })
        }
        12 => Ok(ActionKind::Residual),
        _ => Err(CheckpointError::InvalidData("invalid ActionKind")),
    }
}

fn encode_action(enc: &mut Encoder, a: &Action) {
    let Action {
        kind,
        mon,
        order,
        priority,
        speed,
        original_target,
        source_effect,
        source_ignores_ability,
        fractional_priority,
    } = a;
    encode_action_kind(enc, *kind);
    enc.write_opt(*mon, encode_mon_ref);
    enc.write_u16(*order);
    enc.write_i8(*priority);
    enc.write_i32(*speed);
    enc.write_opt(*original_target, encode_mon_ref);
    enc.write_opt(*source_effect, encode_move_id);
    enc.write_bool(*source_ignores_ability);
    enc.write_i8(*fractional_priority);
}

fn decode_action(dec: &mut Decoder<'_>, dex: &Dex) -> Result<Action, CheckpointError> {
    let kind = decode_action_kind(dec, dex)?;
    let mon = dec.read_opt(decode_mon_ref)?;
    let order = dec.read_u16()?;
    let priority = dec.read_i8()?;
    let speed = dec.read_i32()?;
    let original_target = dec.read_opt(decode_mon_ref)?;
    let source_effect = dec.read_opt(|dec| decode_move_id(dec, dex))?;
    let source_ignores_ability = dec.read_bool()?;
    let fractional_priority = dec.read_i8()?;
    Ok(Action {
        kind,
        mon,
        order,
        priority,
        speed,
        original_target,
        source_effect,
        source_ignores_ability,
        fractional_priority,
    })
}

fn encode_queue(enc: &mut Encoder, q: &Queue) {
    let slice = q.as_slice();
    enc.write_u8(slice.len() as u8);
    for a in slice {
        encode_action(enc, a);
    }
}

fn decode_queue(dec: &mut Decoder<'_>, dex: &Dex) -> Result<Queue, CheckpointError> {
    let len = dec.read_u8()? as usize;
    if len > QUEUE_CAPACITY {
        return Err(CheckpointError::InvalidData("Queue length exceeds capacity"));
    }
    let mut items = StackVec::new();
    for _ in 0..len {
        items.push(decode_action(dec, dex)?);
    }
    Ok(Queue::from_checkpoint(items))
}

fn encode_effect(enc: &mut Encoder, e: Effect) {
    match e {
        Effect::None => enc.write_u8(0),
        Effect::Move(m) => {
            enc.write_u8(1);
            encode_move_id(enc, m);
        }
        Effect::Ability(a) => {
            enc.write_u8(2);
            encode_ability_id(enc, a);
        }
        Effect::Item(i) => {
            enc.write_u8(3);
            encode_item_id(enc, i);
        }
        Effect::Status(s) => {
            enc.write_u8(4);
            encode_status_id(enc, s);
        }
        Effect::Volatile(bit) => {
            enc.write_u8(5);
            enc.write_u8(bit);
        }
        Effect::Side(s) => {
            enc.write_u8(6);
            encode_side_condition(enc, s);
        }
        Effect::Slot(s) => {
            enc.write_u8(7);
            encode_slot_condition(enc, s);
        }
        Effect::Weather(w) => {
            enc.write_u8(8);
            encode_weather(enc, w);
        }
        Effect::Terrain(t) => {
            enc.write_u8(9);
            encode_terrain(enc, t);
        }
        Effect::PseudoWeather(pw) => {
            enc.write_u8(10);
            encode_pseudo_weather(enc, pw);
        }
        Effect::Condition(c) => {
            enc.write_u8(11);
            enc.write_u8(match c {
                Condition::Other => 0,
                Condition::Recoil => 1,
                Condition::StruggleRecoil => 2,
                Condition::Drain => 3,
                Condition::Confused => 4,
                Condition::Synchronize => 5,
            });
        }
    }
}

fn decode_effect(dec: &mut Decoder<'_>, dex: &Dex) -> Result<Effect, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(Effect::None),
        1 => Ok(Effect::Move(decode_move_id(dec, dex)?)),
        2 => Ok(Effect::Ability(decode_ability_id(dec, dex)?)),
        3 => Ok(Effect::Item(decode_item_id(dec, dex)?)),
        4 => Ok(Effect::Status(decode_status_id(dec)?)),
        5 => {
            let bit = dec.read_u8()?;
            if bit >= 128 {
                return Err(CheckpointError::InvalidData("Effect::Volatile bit >= 128"));
            }
            Ok(Effect::Volatile(bit))
        }
        6 => Ok(Effect::Side(decode_side_condition(dec)?)),
        7 => Ok(Effect::Slot(decode_slot_condition(dec)?)),
        8 => Ok(Effect::Weather(decode_weather(dec)?)),
        9 => Ok(Effect::Terrain(decode_terrain(dec)?)),
        10 => Ok(Effect::PseudoWeather(decode_pseudo_weather(dec)?)),
        11 => Ok(Effect::Condition(match dec.read_u8()? {
            0 => Condition::Other,
            1 => Condition::Recoil,
            2 => Condition::StruggleRecoil,
            3 => Condition::Drain,
            4 => Condition::Confused,
            5 => Condition::Synchronize,
            _ => return Err(CheckpointError::InvalidData("invalid Condition")),
        })),
        _ => Err(CheckpointError::InvalidData("invalid Effect")),
    }
}

fn encode_faint_data(enc: &mut Encoder, f: FaintData) {
    let FaintData { pos, source, effect } = f;
    encode_position(enc, pos);
    enc.write_opt(source, encode_position);
    encode_effect(enc, effect);
}

fn decode_faint_data(dec: &mut Decoder<'_>, dex: &Dex) -> Result<FaintData, CheckpointError> {
    let pos = decode_position(dec)?;
    let source = dec.read_opt(decode_position)?;
    let effect = decode_effect(dec, dex)?;
    Ok(FaintData { pos, source, effect })
}

fn encode_order_state(enc: &mut Encoder, o: &OrderState) {
    let OrderState {
        last_move,
        source_effect,
        smart_target,
        effect_order,
        priority_override,
        revived_switching,
        revived_resolving,
        revived_in_slot,
        pledge_ignores_ability,
        source_ignores_ability,
        locked,
        stale_active,
        stale_slots,
        called_move,
        hit_order,
    } = o;
    enc.write_opt(*last_move, encode_move_id);
    enc.write_opt(*source_effect, encode_move_id);
    enc.write_bool(*smart_target);
    enc.write_u16(*effect_order);
    enc.write_opt(*priority_override, Encoder::write_i8);
    enc.write_opt(*revived_switching, encode_position);
    enc.write_opt(*revived_resolving, encode_position);
    enc.write_bool(*revived_in_slot);
    enc.write_bool(*pledge_ignores_ability);
    enc.write_bool(*source_ignores_ability);
    enc.write_opt(*locked, encode_side_mon_id);
    for side in stale_active {
        for &slot in side {
            enc.write_opt(slot, Encoder::write_u8);
        }
    }
    enc.write_u8(*stale_slots);
    enc.write_opt(*called_move, |enc, cm| {
        let CalledMove { ty, has_sheer_force, ignore_ability } = cm;
        enc.write_opt(ty, encode_type);
        enc.write_bool(has_sheer_force);
        enc.write_bool(ignore_ability);
    });
    enc.write_u16(*hit_order);
}

fn decode_order_counter(dec: &mut Decoder<'_>) -> Result<u16, CheckpointError> {
    let n = dec.read_u16()?;
    if n > MAX_ORDER {
        return Err(CheckpointError::InvalidData("order counter out of range"));
    }
    Ok(n)
}

fn decode_order_state(dec: &mut Decoder<'_>, dex: &Dex) -> Result<OrderState, CheckpointError> {
    let last_move = dec.read_opt(|dec| decode_move_id(dec, dex))?;
    let source_effect = dec.read_opt(|dec| decode_move_id(dec, dex))?;
    let smart_target = dec.read_bool()?;
    let effect_order = decode_order_counter(dec)?;
    let priority_override = dec.read_opt(Decoder::read_i8)?;
    let revived_switching = dec.read_opt(decode_position)?;
    let revived_resolving = dec.read_opt(decode_position)?;
    let revived_in_slot = dec.read_bool()?;
    let pledge_ignores_ability = dec.read_bool()?;
    let source_ignores_ability = dec.read_bool()?;
    let locked = dec.read_opt(decode_side_mon_id)?;
    let mut stale_active = [[None; MAX_ACTIVE]; 2];
    for side in &mut stale_active {
        for slot in side.iter_mut() {
            *slot = dec.read_opt(|dec| {
                let id = dec.read_u8()?;
                if (id as usize) >= MAX_TEAM {
                    return Err(CheckpointError::InvalidData("stale_active id out of range"));
                }
                Ok(id)
            })?;
        }
    }
    let stale_slots = dec.read_u8()?;
    let called_move = dec.read_opt(|dec| {
        let ty = dec.read_opt(decode_type)?;
        let has_sheer_force = dec.read_bool()?;
        let ignore_ability = dec.read_bool()?;
        Ok(CalledMove { ty, has_sheer_force, ignore_ability })
    })?;
    let hit_order = decode_order_counter(dec)?;
    Ok(OrderState {
        last_move,
        source_effect,
        smart_target,
        effect_order,
        priority_override,
        revived_switching,
        revived_resolving,
        revived_in_slot,
        pledge_ignores_ability,
        source_ignores_ability,
        locked,
        stale_active,
        stale_slots,
        called_move,
        hit_order,
    })
}

fn encode_move_state(enc: &mut Encoder, ms: &MoveState) {
    let MoveState {
        ignore_ability,
        infiltrates,
        bypass_sub,
        active_target,
        hit,
        has_sheer_force,
        ignore_accuracy,
        ignore_evasion,
        chance_doublings,
        hit_number,
        ruined,
        aura_booster,
        has_aura_break,
        category,
        ty,
        type_changer,
        ignore_immunity_fighting_normal,
        added_flinch,
        spread_hit,
        parental_bond,
        bypass_protect,
        bypass_ability,
        has_bounced,
        is_external,
        total_damage,
        last_damage,
        accuracy_true,
        tracks_target,
        no_multiaccuracy,
        total_damage_of,
        fling,
        smart_hit_target,
        stellar_boosted,
        beat_up,
    } = ms;
    enc.write_bool(*ignore_ability);
    enc.write_bool(*infiltrates);
    enc.write_bool(*bypass_sub);
    enc.write_opt(*active_target, encode_position);
    for h in hit {
        let MoveHitData { crit, type_mod } = *h;
        enc.write_bool(crit);
        enc.write_i8(type_mod);
    }
    enc.write_bool(*has_sheer_force);
    enc.write_bool(*ignore_accuracy);
    enc.write_bool(*ignore_evasion);
    enc.write_u8(*chance_doublings);
    enc.write_u8(*hit_number);
    for &r in ruined {
        enc.write_opt(r, encode_position);
    }
    enc.write_opt(*aura_booster, encode_position);
    enc.write_bool(*has_aura_break);
    enc.write_opt(*category, encode_move_category);
    enc.write_opt(*ty, encode_type);
    enc.write_opt(*type_changer, encode_ability_id);
    enc.write_bool(*ignore_immunity_fighting_normal);
    enc.write_bool(*added_flinch);
    enc.write_bool(*spread_hit);
    enc.write_bool(*parental_bond);
    enc.write_u8(*bypass_protect);
    enc.write_opt(*bypass_ability, encode_ability_id);
    enc.write_bool(*has_bounced);
    enc.write_bool(*is_external);
    enc.write_u32(*total_damage);
    for &d in last_damage {
        enc.write_u16(d);
    }
    enc.write_bool(*accuracy_true);
    enc.write_bool(*tracks_target);
    enc.write_bool(*no_multiaccuracy);
    encode_move_id(enc, total_damage_of.0);
    enc.write_u32(total_damage_of.1);
    enc.write_opt(*fling, encode_item_id);
    enc.write_opt(*smart_hit_target, encode_position);
    enc.write_bool(*stellar_boosted);
    enc.write_u8(beat_up.len() as u8);
    for &sp in beat_up.iter() {
        encode_species_id(enc, sp);
    }
}

fn decode_move_state(dec: &mut Decoder<'_>, dex: &Dex) -> Result<MoveState, CheckpointError> {
    let ignore_ability = dec.read_bool()?;
    let infiltrates = dec.read_bool()?;
    let bypass_sub = dec.read_bool()?;
    let active_target = dec.read_opt(decode_position)?;
    let mut hit = [MoveHitData::default(); 4];
    for h in &mut hit {
        *h = MoveHitData { crit: dec.read_bool()?, type_mod: dec.read_i8()? };
    }
    let has_sheer_force = dec.read_bool()?;
    let ignore_accuracy = dec.read_bool()?;
    let ignore_evasion = dec.read_bool()?;
    let chance_doublings = dec.read_u8()?;
    let hit_number = dec.read_u8()?;
    let ruined = [
        dec.read_opt(decode_position)?,
        dec.read_opt(decode_position)?,
        dec.read_opt(decode_position)?,
        dec.read_opt(decode_position)?,
    ];
    let aura_booster = dec.read_opt(decode_position)?;
    let has_aura_break = dec.read_bool()?;
    let category = dec.read_opt(decode_move_category)?;
    let ty = dec.read_opt(decode_type)?;
    let type_changer = dec.read_opt(|dec| decode_ability_id(dec, dex))?;
    let ignore_immunity_fighting_normal = dec.read_bool()?;
    let added_flinch = dec.read_bool()?;
    let spread_hit = dec.read_bool()?;
    let parental_bond = dec.read_bool()?;
    let bypass_protect = dec.read_u8()?;
    let bypass_ability = dec.read_opt(|dec| decode_ability_id(dec, dex))?;
    let has_bounced = dec.read_bool()?;
    let is_external = dec.read_bool()?;
    let total_damage = dec.read_u32()?;
    let last_damage = [dec.read_u16()?, dec.read_u16()?, dec.read_u16()?, dec.read_u16()?];
    let accuracy_true = dec.read_bool()?;
    let tracks_target = dec.read_bool()?;
    let no_multiaccuracy = dec.read_bool()?;
    let total_damage_of = (decode_move_id(dec, dex)?, dec.read_u32()?);
    let fling = dec.read_opt(|dec| decode_item_id(dec, dex))?;
    let smart_hit_target = dec.read_opt(decode_position)?;
    let stellar_boosted = dec.read_bool()?;
    let beat_up_len = dec.read_u8()? as usize;
    if beat_up_len > MAX_TEAM {
        return Err(CheckpointError::InvalidData("MoveState beat_up too long"));
    }
    let mut beat_up = StackVec::new();
    for _ in 0..beat_up_len {
        beat_up.push(decode_species_id(dec, dex)?);
    }
    Ok(MoveState {
        ignore_ability,
        infiltrates,
        bypass_sub,
        active_target,
        hit,
        has_sheer_force,
        ignore_accuracy,
        ignore_evasion,
        chance_doublings,
        hit_number,
        ruined,
        aura_booster,
        has_aura_break,
        category,
        ty,
        type_changer,
        ignore_immunity_fighting_normal,
        added_flinch,
        spread_hit,
        parental_bond,
        bypass_protect,
        bypass_ability,
        has_bounced,
        is_external,
        total_damage,
        last_damage,
        accuracy_true,
        tracks_target,
        no_multiaccuracy,
        total_damage_of,
        fling,
        smart_hit_target,
        stellar_boosted,
        beat_up,
    })
}

// ---------------------------------------------------------------------------
// Outcomes.

fn encode_outcome_kind(enc: &mut Encoder, k: OutcomeKind) {
    enc.write_u8(match k {
        OutcomeKind::Hit => 0,
        OutcomeKind::Crit => 1,
        OutcomeKind::Damage => 2,
        OutcomeKind::Effect => 3,
        OutcomeKind::SpeedTie => 4,
        OutcomeKind::Turns => 5,
        OutcomeKind::Hits => 6,
    });
}

fn decode_outcome_kind(dec: &mut Decoder<'_>) -> Result<OutcomeKind, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(OutcomeKind::Hit),
        1 => Ok(OutcomeKind::Crit),
        2 => Ok(OutcomeKind::Damage),
        3 => Ok(OutcomeKind::Effect),
        4 => Ok(OutcomeKind::SpeedTie),
        5 => Ok(OutcomeKind::Turns),
        6 => Ok(OutcomeKind::Hits),
        _ => Err(CheckpointError::InvalidData("invalid OutcomeKind")),
    }
}

fn encode_outcome_value(enc: &mut Encoder, v: OutcomeValue) {
    match v {
        OutcomeValue::Happens(b) => {
            enc.write_u8(0);
            enc.write_bool(b);
        }
        OutcomeValue::Number(n) => {
            enc.write_u8(1);
            enc.write_u8(n);
        }
        OutcomeValue::Order(ord) => {
            enc.write_u8(2);
            enc.write_u8(ord.len() as u8);
            for &p in ord.iter() {
                encode_position(enc, p);
            }
        }
    }
}

fn decode_outcome_value(dec: &mut Decoder<'_>) -> Result<OutcomeValue, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(OutcomeValue::Happens(dec.read_bool()?)),
        1 => Ok(OutcomeValue::Number(dec.read_u8()?)),
        2 => {
            let len = dec.read_u8()? as usize;
            if len > 4 {
                return Err(CheckpointError::InvalidData("OutcomeValue::Order too long"));
            }
            let mut ord = StackVec::new();
            for _ in 0..len {
                ord.push(decode_position(dec)?);
            }
            Ok(OutcomeValue::Order(ord))
        }
        _ => Err(CheckpointError::InvalidData("invalid OutcomeValue")),
    }
}

fn intern_why(s: &str) -> Result<&'static str, CheckpointError> {
    match s {
        "" => Ok(""),
        x if x == CERTAIN => Ok(CERTAIN),
        x if x == RANGE => Ok(RANGE),
        x if x == NO_EFFECT => Ok(NO_EFFECT),
        _ => Err(CheckpointError::InvalidData("unknown OutcomeReport why string")),
    }
}

fn intern_label_effect(s: &str, dex: &Dex) -> Result<&'static str, CheckpointError> {
    const KNOWN: &[&str] = &[
        "",
        "actions",
        "allyswitch",
        "boost",
        "brn",
        "confusion",
        "confusionself",
        "cursedbody",
        "cutecharm",
        "effects",
        "ficklebeam",
        "flamebody",
        "flinch",
        "focusband",
        "frz",
        "fullparalysis",
        "healer",
        "infatuated",
        "lockedmove",
        "other",
        "par",
        "partiallytrapped",
        "poisonpoint",
        "poisontouch",
        "protect",
        "psn",
        "quickclaw",
        "quickdraw",
        "selfboost",
        "shedskin",
        "slp",
        "static",
        "thaw",
        "tox",
        "toxicchain",
    ];
    if let Some(&k) = KNOWN.iter().find(|&&k| k == s) {
        return Ok(k);
    }
    // Also accept any move secondary's volatile_status string in the dex.
    for mv in dex.moves {
        for sec in mv.secondaries {
            if sec.volatile_status == Some(s) {
                return Ok(sec.volatile_status.unwrap());
            }
        }
    }
    Err(CheckpointError::InvalidData("unknown outcome Label effect"))
}

fn encode_outcomes(enc: &mut Encoder, o: &Outcomes) {
    let Outcomes { names, record, damage_capture } = o;
    enc.write_var_u32(names.len() as u32);
    for n in names {
        let Named { name, came_up, set, impossible, overruled, why } = n;
        let OutcomeName { kind, user, target, move_id, effect, hit, nth, turn, value } = name;
        encode_outcome_kind(enc, *kind);
        enc.write_opt(*user, encode_position);
        enc.write_opt(*target, encode_position);
        enc.write_opt(*move_id, encode_move_id);
        enc.write_opt(effect.as_deref(), Encoder::write_str);
        enc.write_opt(*hit, Encoder::write_u8);
        enc.write_opt(*nth, Encoder::write_u16);
        enc.write_u16(*turn);
        encode_outcome_value(enc, *value);
        enc.write_u16(*came_up);
        enc.write_u16(*set);
        enc.write_u16(*impossible);
        enc.write_u16(*overruled);
        enc.write_str(why);
    }
    enc.write_opt(record.as_deref(), |enc, drawn| {
        enc.write_var_u32(drawn.len() as u32);
        for d in drawn {
            let Drawn { turn, label, value } = d;
            let Label { kind, user, target, move_id, effect, hit } = *label;
            enc.write_u16(*turn);
            encode_outcome_kind(enc, kind);
            enc.write_opt(user, encode_position);
            enc.write_opt(target, encode_position);
            enc.write_opt(move_id, encode_move_id);
            enc.write_str(effect);
            enc.write_u8(hit);
            encode_outcome_value(enc, *value);
        }
    });
    enc.write_opt(*damage_capture, |enc, dc| {
        let QueryDamageCapture { target, hit, raw_damage } = dc;
        encode_position(enc, target);
        enc.write_bool(hit);
        enc.write_u32(raw_damage);
    });
}

fn decode_outcomes(dec: &mut Decoder<'_>, dex: &Dex) -> Result<Outcomes, CheckpointError> {
    let names_len = dec.read_len(MAX_OUTCOME_NAMES)?;
    // Minimum encoded size per Named entry is > 16 bytes.
    if names_len > dec.remaining() / 16 {
        return Err(CheckpointError::Truncated);
    }
    let mut names = Vec::with_capacity(names_len);
    for _ in 0..names_len {
        let kind = decode_outcome_kind(dec)?;
        let user = dec.read_opt(decode_outcome_position)?;
        let target = dec.read_opt(decode_outcome_position)?;
        let move_id = dec.read_opt(|dec| decode_move_id(dec, dex))?;
        let effect = dec.read_opt(|dec| Ok(dec.read_str()?.to_string()))?;
        let hit = dec.read_opt(Decoder::read_u8)?;
        let nth = dec.read_opt(Decoder::read_u16)?;
        let turn = dec.read_u16()?;
        let value = decode_outcome_value(dec)?;
        let came_up = dec.read_u16()?;
        let set = dec.read_u16()?;
        let impossible = dec.read_u16()?;
        let overruled = dec.read_u16()?;
        let why = intern_why(dec.read_str()?)?;
        names.push(Named {
            name: OutcomeName { kind, user, target, move_id, effect, hit, nth, turn, value },
            came_up,
            set,
            impossible,
            overruled,
            why,
        });
    }
    let record = dec.read_opt(|dec| {
        let len = dec.read_len(MAX_OUTCOME_RECORDS)?;
        if len > dec.remaining() / 8 {
            return Err(CheckpointError::Truncated);
        }
        let mut v = Vec::with_capacity(len);
        for _ in 0..len {
            let turn = dec.read_u16()?;
            let kind = decode_outcome_kind(dec)?;
            let user = dec.read_opt(decode_outcome_position)?;
            let target = dec.read_opt(decode_outcome_position)?;
            let move_id = dec.read_opt(|dec| decode_move_id(dec, dex))?;
            let effect = intern_label_effect(dec.read_str()?, dex)?;
            let hit = dec.read_u8()?;
            let value = decode_outcome_value(dec)?;
            v.push(Drawn { turn, label: Label { kind, user, target, move_id, effect, hit }, value });
        }
        Ok(v)
    })?;
    let damage_capture = dec.read_opt(|dec| {
        let target = decode_position(dec)?;
        let hit = dec.read_bool()?;
        let raw_damage = dec.read_u32()?;
        Ok(QueryDamageCapture { target, hit, raw_damage })
    })?;
    Ok(Outcomes { names, record, damage_capture })
}

// ---------------------------------------------------------------------------
// Top-level Battle encode / decode.

pub(crate) fn encode_battle(enc: &mut Encoder, battle: &Battle) {
    // Exhaustive destructuring: adding any field to `Battle` fails to compile
    // here until it is explicitly saved or recomputed.
    let Battle {
        format,
        state,
        rng,
        seed,
        requests,
        pending,
        log,
        result,
        faint_queue,
        queue,
        mid_turn,
        active_move,
        order,
        move_state,
        event_filter,
        prefixed_filter,
        // Transient / memoized fields recomputed on restore:
        masks_cache: _,
        masks_cached: _,
        conditions_version: _,
        masks_memo: _,
        handler_sorts: _,
        handler_calls: _,
        fresh_speeds: _,
        legal: _,
        outcomes,
    } = battle;

    encode_format(enc, format);
    encode_battle_state(enc, state);
    encode_rng(enc, rng);
    encode_seed(enc, *seed);
    for &r in requests {
        encode_request(enc, r);
    }
    for &p in pending {
        enc.write_opt(p, encode_choice);
    }
    encode_event_log(enc, log);
    enc.write_opt(*result, encode_battle_result);
    enc.write_u8(faint_queue.len() as u8);
    for &f in faint_queue.iter() {
        encode_faint_data(enc, f);
    }
    encode_queue(enc, queue);
    enc.write_bool(*mid_turn);
    enc.write_opt(*active_move, |enc, (pos, m)| {
        encode_position(enc, pos);
        encode_move_id(enc, m);
    });
    encode_order_state(enc, order);
    encode_move_state(enc, move_state);
    enc.write_u128(*event_filter);
    enc.write_u128(*prefixed_filter);
    enc.write_opt(outcomes.as_deref(), encode_outcomes);
}

pub(crate) fn decode_battle(dec: &mut Decoder<'_>) -> Result<Battle, CheckpointError> {
    let format = decode_format(dec)?;
    let dex = format.dex;
    let state = decode_battle_state(dec, dex, format.active_per_side())?;
    let rng = decode_rng(dec)?;
    let seed = decode_seed(dec)?;
    let requests = [decode_request(dec)?, decode_request(dec)?];
    let pending = [dec.read_opt(decode_choice)?, dec.read_opt(decode_choice)?];
    let log = decode_event_log(dec, dex)?;
    let result = dec.read_opt(decode_battle_result)?;
    let faint_len = dec.read_u8()? as usize;
    if faint_len > 4 {
        return Err(CheckpointError::InvalidData("faint_queue too long"));
    }
    let mut faint_queue = StackVec::new();
    for _ in 0..faint_len {
        faint_queue.push(decode_faint_data(dec, dex)?);
    }
    let queue = decode_queue(dec, dex)?;
    let mid_turn = dec.read_bool()?;
    let active_move = dec.read_opt(|dec| Ok((decode_position(dec)?, decode_action_move_id(dec, dex)?)))?;
    let order = decode_order_state(dec, dex)?;
    let move_state = decode_move_state(dec, dex)?;
    let saved_event_filter = dec.read_u128()?;
    let saved_prefixed_filter = dec.read_u128()?;
    let outcomes = dec.read_opt(|dec| decode_outcomes(dec, dex).map(Box::new))?;

    let mut battle = Battle {
        format,
        state,
        rng,
        seed,
        requests,
        pending,
        log,
        result,
        faint_queue,
        queue,
        mid_turn,
        active_move,
        order,
        move_state,
        event_filter: saved_event_filter,
        prefixed_filter: saved_prefixed_filter,
        masks_cache: resolve::events::Masks::NONE,
        masks_cached: resolve::events::Cached::No,
        conditions_version: 0,
        masks_memo: resolve::events::MasksMemo::EMPTY,
        handler_sorts: 0,
        handler_calls: 0,
        fresh_speeds: 0,
        legal: [crate::legal::LegalActions::default(); 2],
        outcomes,
    };
    let (computed_event, computed_prefixed) = resolve::events::filters(&battle);
    battle.event_filter |= computed_event;
    battle.prefixed_filter |= computed_prefixed;
    battle.refresh_legal();
    check_consistency(&battle)?;
    Ok(battle)
}

/// The checks that span fields, made once the whole battle is decoded: an
/// active slot is empty only once its Pokémon has fainted, every side asked to
/// choose can, and every choice already submitted answers its side's request.
fn check_consistency(battle: &Battle) -> Result<(), CheckpointError> {
    for side in SideId::BOTH {
        let i = side.index();
        let s = battle.state.side(side);
        let empty_but_standing = |(slot, mon): (usize, &PokemonState)| s.active[slot].is_none() && !mon.is_fainted();
        if battle.state.turn > 0
            && s.team.iter().take(battle.format.active_per_side()).enumerate().any(empty_but_standing)
        {
            return Err(CheckpointError::InvalidData("an empty active slot whose Pokémon has not fainted"));
        }
        if let Some(choice) = battle.pending[i] {
            if battle.result.is_some() || crate::legal::issued_actions(battle, side).check(&choice).is_err() {
                return Err(CheckpointError::InvalidData("pending choice is not legal"));
            }
        } else if matches!(battle.requests[i], Request::Move | Request::ForceSwitch { .. })
            && !battle.legal[i].is_waiting()
            && battle.legal[i].joint().is_empty()
        {
            return Err(CheckpointError::InvalidData("a request with no legal choice"));
        }
    }
    Ok(())
}
