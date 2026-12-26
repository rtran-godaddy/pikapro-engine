//! Exhaustive serialization and deserialization for [`EventLog`] and
//! [`BattleEvent`].

use pikapro_data::Dex;

use super::CheckpointError;
use super::codec::{Decoder, Encoder};
use super::state::{
    decode_ability_id, decode_boost_id, decode_gender, decode_item_id, decode_move_category, decode_move_id,
    decode_position, decode_side_condition, decode_side_id, decode_species_id, decode_status, decode_terrain,
    decode_type, decode_type_set, decode_weather, encode_ability_id, encode_boost_id, encode_gender, encode_item_id,
    encode_move_category, encode_move_id, encode_position, encode_side_condition, encode_side_id, encode_species_id,
    encode_status, encode_terrain, encode_type, encode_type_set, encode_weather,
};
use crate::event::{
    AbilityNote, Actor, BattleEvent, CantReason, Cause, DamageSource, EffectName, EventLog, FailNote, FieldEffect,
    HealSource, Hint, ItemEndNote, LineArg, ManipulationVolatile, Message, MoveAnim, MoveAttr, MoveFrom, SpreadSlots,
    Volatile, VolatileEffect,
};
use crate::state::{MAX_ACTIVE, MAX_TEAM, Position};

/// Upper bound on events in a checkpoint (guards against huge allocations).
const MAX_EVENTS: usize = 2_000_000;

fn intern_event_text(s: &str) -> Result<&'static str, CheckpointError> {
    const KNOWN: &[&str] = &[
        "",
        "As One",
        "Attract",
        "Charge",
        "Disable",
        "Illusion",
        "Protosynthesis",
        "Quark Drive",
        "Slow Start",
        "[consumed]",
        "[fromitem]",
        "accuracy",
        "atk",
        "confusion",
        "def",
        "evasion",
        "fallen0",
        "fallen1",
        "fallen2",
        "fallen3",
        "fallen4",
        "fallen5",
        "protosynthesisatk",
        "protosynthesisdef",
        "protosynthesisspa",
        "protosynthesisspd",
        "protosynthesisspe",
        "quarkdriveatk",
        "quarkdrivedef",
        "quarkdrivespa",
        "quarkdrivespd",
        "quarkdrivespe",
        "spa",
        "spd",
        "spe",
        "typechange",
        "unboost",
    ];
    KNOWN.iter().copied().find(|&k| k == s).ok_or(CheckpointError::InvalidData("unknown event text literal"))
}

fn encode_actor(enc: &mut Encoder, a: Actor) {
    let Actor { pos, species, active, id } = a;
    encode_position(enc, pos);
    encode_species_id(enc, species);
    enc.write_bool(active);
    enc.write_u8(id);
}

fn decode_actor(dec: &mut Decoder<'_>, dex: &Dex) -> Result<Actor, CheckpointError> {
    // A Pokémon off the field is named by its team position.
    let side = decode_side_id(dec)?;
    let slot = dec.read_u8()?;
    let species = decode_species_id(dec, dex)?;
    let active = dec.read_bool()?;
    if (slot as usize) >= if active { MAX_ACTIVE } else { MAX_TEAM } {
        return Err(CheckpointError::InvalidData("Actor position out of range"));
    }
    let pos = Position { side, slot };
    let id = dec.read_u8()?;
    if (id as usize) >= MAX_TEAM {
        return Err(CheckpointError::InvalidData("Actor id out of range"));
    }
    Ok(Actor { pos, species, active, id })
}

fn encode_effect_name(enc: &mut Encoder, e: EffectName) {
    match e {
        EffectName::Ability(a) => {
            enc.write_u8(0);
            encode_ability_id(enc, a);
        }
        EffectName::Item(i) => {
            enc.write_u8(1);
            encode_item_id(enc, i);
        }
        EffectName::Move(m) => {
            enc.write_u8(2);
            encode_move_id(enc, m);
        }
    }
}

fn decode_effect_name(dec: &mut Decoder<'_>, dex: &Dex) -> Result<EffectName, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(EffectName::Ability(decode_ability_id(dec, dex)?)),
        1 => Ok(EffectName::Item(decode_item_id(dec, dex)?)),
        2 => Ok(EffectName::Move(decode_move_id(dec, dex)?)),
        _ => Err(CheckpointError::InvalidData("invalid EffectName")),
    }
}

fn encode_cause(enc: &mut Encoder, c: Cause) {
    let Cause { effect, of } = c;
    encode_effect_name(enc, effect);
    enc.write_opt(of, encode_actor);
}

fn decode_cause(dec: &mut Decoder<'_>, dex: &Dex) -> Result<Cause, CheckpointError> {
    let effect = decode_effect_name(dec, dex)?;
    let of = dec.read_opt(|dec| decode_actor(dec, dex))?;
    Ok(Cause { effect, of })
}

fn encode_damage_source(enc: &mut Encoder, s: DamageSource) {
    match s {
        DamageSource::Move => enc.write_u8(0),
        DamageSource::Status(st) => {
            enc.write_u8(1);
            encode_status(enc, st);
        }
        DamageSource::Recoil => enc.write_u8(2),
        DamageSource::MoveRecoil => enc.write_u8(3),
        DamageSource::Confusion => enc.write_u8(4),
        DamageSource::Weather(w) => {
            enc.write_u8(5);
            encode_weather(enc, w);
        }
        DamageSource::MoveEffect { move_id, of } => {
            enc.write_u8(6);
            encode_move_id(enc, move_id);
            encode_actor(enc, of);
        }
        DamageSource::MoveCondition(m) => {
            enc.write_u8(7);
            encode_move_id(enc, m);
        }
        DamageSource::Effect(c) => {
            enc.write_u8(8);
            encode_cause(enc, c);
        }
        DamageSource::Species(sp) => {
            enc.write_u8(9);
            encode_species_id(enc, sp);
        }
    }
}

fn decode_damage_source(dec: &mut Decoder<'_>, dex: &Dex) -> Result<DamageSource, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(DamageSource::Move),
        1 => Ok(DamageSource::Status(decode_status(dec)?)),
        2 => Ok(DamageSource::Recoil),
        3 => Ok(DamageSource::MoveRecoil),
        4 => Ok(DamageSource::Confusion),
        5 => Ok(DamageSource::Weather(decode_weather(dec)?)),
        6 => Ok(DamageSource::MoveEffect { move_id: decode_move_id(dec, dex)?, of: decode_actor(dec, dex)? }),
        7 => Ok(DamageSource::MoveCondition(decode_move_id(dec, dex)?)),
        8 => Ok(DamageSource::Effect(decode_cause(dec, dex)?)),
        9 => Ok(DamageSource::Species(decode_species_id(dec, dex)?)),
        _ => Err(CheckpointError::InvalidData("invalid DamageSource")),
    }
}

fn encode_volatile(enc: &mut Encoder, v: Volatile) {
    enc.write_u8(match v {
        Volatile::Confusion => 0,
        Volatile::Taunt => 1,
        Volatile::Encore => 2,
        Volatile::Disable => 3,
    });
}

fn decode_volatile(dec: &mut Decoder<'_>) -> Result<Volatile, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(Volatile::Confusion),
        1 => Ok(Volatile::Taunt),
        2 => Ok(Volatile::Encore),
        3 => Ok(Volatile::Disable),
        _ => Err(CheckpointError::InvalidData("invalid Volatile")),
    }
}

fn encode_manipulation_volatile(enc: &mut Encoder, v: ManipulationVolatile) {
    match v {
        ManipulationVolatile::AquaRing => enc.write_u8(0),
        ManipulationVolatile::Ingrain => enc.write_u8(1),
        ManipulationVolatile::Charge => enc.write_u8(2),
        ManipulationVolatile::FocusEnergy => enc.write_u8(3),
        ManipulationVolatile::DragonCheer => enc.write_u8(4),
        ManipulationVolatile::TarShot => enc.write_u8(5),
        ManipulationVolatile::Stockpile(n) => {
            enc.write_u8(6);
            enc.write_u8(n);
        }
        ManipulationVolatile::PowerTrick => enc.write_u8(7),
        ManipulationVolatile::PowerShift => enc.write_u8(8),
    }
}

fn decode_manipulation_volatile(dec: &mut Decoder<'_>) -> Result<ManipulationVolatile, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(ManipulationVolatile::AquaRing),
        1 => Ok(ManipulationVolatile::Ingrain),
        2 => Ok(ManipulationVolatile::Charge),
        3 => Ok(ManipulationVolatile::FocusEnergy),
        4 => Ok(ManipulationVolatile::DragonCheer),
        5 => Ok(ManipulationVolatile::TarShot),
        6 => Ok(ManipulationVolatile::Stockpile(dec.read_u8()?)),
        7 => Ok(ManipulationVolatile::PowerTrick),
        8 => Ok(ManipulationVolatile::PowerShift),
        _ => Err(CheckpointError::InvalidData("invalid ManipulationVolatile")),
    }
}

fn encode_cant_reason(enc: &mut Encoder, r: CantReason) {
    match r {
        CantReason::Flinch => enc.write_u8(0),
        CantReason::Recharge => enc.write_u8(1),
        CantReason::Taunt(m) => {
            enc.write_u8(2);
            encode_move_id(enc, m);
        }
        CantReason::Disable(m) => {
            enc.write_u8(3);
            encode_move_id(enc, m);
        }
    }
}

fn decode_cant_reason(dec: &mut Decoder<'_>, dex: &Dex) -> Result<CantReason, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(CantReason::Flinch),
        1 => Ok(CantReason::Recharge),
        2 => Ok(CantReason::Taunt(decode_move_id(dec, dex)?)),
        3 => Ok(CantReason::Disable(decode_move_id(dec, dex)?)),
        _ => Err(CheckpointError::InvalidData("invalid CantReason")),
    }
}

fn encode_move_from(enc: &mut Encoder, f: MoveFrom) {
    match f {
        MoveFrom::LockedMove => enc.write_u8(0),
        MoveFrom::Move(m) => {
            enc.write_u8(1);
            encode_move_id(enc, m);
        }
        MoveFrom::Ability(a) => {
            enc.write_u8(2);
            encode_ability_id(enc, a);
        }
    }
}

fn decode_move_from(dec: &mut Decoder<'_>, dex: &Dex) -> Result<MoveFrom, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(MoveFrom::LockedMove),
        1 => Ok(MoveFrom::Move(decode_move_id(dec, dex)?)),
        2 => Ok(MoveFrom::Ability(decode_ability_id(dec, dex)?)),
        _ => Err(CheckpointError::InvalidData("invalid MoveFrom")),
    }
}

fn encode_heal_source(enc: &mut Encoder, s: HealSource) {
    match s {
        HealSource::Move => enc.write_u8(0),
        HealSource::Drain { of } => {
            enc.write_u8(1);
            encode_actor(enc, of);
        }
        HealSource::Terrain(t) => {
            enc.write_u8(2);
            encode_terrain(enc, t);
        }
        HealSource::Effect(c) => {
            enc.write_u8(3);
            encode_cause(enc, c);
        }
    }
}

fn decode_heal_source(dec: &mut Decoder<'_>, dex: &Dex) -> Result<HealSource, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(HealSource::Move),
        1 => Ok(HealSource::Drain { of: decode_actor(dec, dex)? }),
        2 => Ok(HealSource::Terrain(decode_terrain(dec)?)),
        3 => Ok(HealSource::Effect(decode_cause(dec, dex)?)),
        _ => Err(CheckpointError::InvalidData("invalid HealSource")),
    }
}

fn encode_field_effect(enc: &mut Encoder, e: FieldEffect) {
    match e {
        FieldEffect::Terrain(t) => {
            enc.write_u8(0);
            encode_terrain(enc, t);
        }
        FieldEffect::TrickRoom => enc.write_u8(1),
        FieldEffect::Gravity => enc.write_u8(2),
        FieldEffect::MagicRoom => enc.write_u8(3),
        FieldEffect::WonderRoom => enc.write_u8(4),
    }
}

fn decode_field_effect(dec: &mut Decoder<'_>) -> Result<FieldEffect, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(FieldEffect::Terrain(decode_terrain(dec)?)),
        1 => Ok(FieldEffect::TrickRoom),
        2 => Ok(FieldEffect::Gravity),
        3 => Ok(FieldEffect::MagicRoom),
        4 => Ok(FieldEffect::WonderRoom),
        _ => Err(CheckpointError::InvalidData("invalid FieldEffect")),
    }
}

fn encode_volatile_effect(enc: &mut Encoder, e: VolatileEffect) {
    match e {
        VolatileEffect::Substitute => enc.write_u8(0),
        VolatileEffect::PartiallyTrapped(m) => {
            enc.write_u8(1);
            encode_move_id(enc, m);
        }
        VolatileEffect::Trapped => enc.write_u8(2),
        VolatileEffect::NoRetreat => enc.write_u8(3),
        VolatileEffect::LeechSeed => enc.write_u8(4),
        VolatileEffect::Yawn => enc.write_u8(5),
        VolatileEffect::Curse => enc.write_u8(6),
        VolatileEffect::PerishSong => enc.write_u8(7),
        VolatileEffect::DestinyBond => enc.write_u8(8),
        VolatileEffect::Attract => enc.write_u8(9),
        VolatileEffect::Torment => enc.write_u8(10),
        VolatileEffect::SaltCure => enc.write_u8(11),
        VolatileEffect::SyrupBomb => enc.write_u8(12),
        VolatileEffect::ThroatChop => enc.write_u8(13),
        VolatileEffect::HealBlock => enc.write_u8(14),
        VolatileEffect::Imprison => enc.write_u8(15),
        VolatileEffect::GlaiveRush => enc.write_u8(16),
        VolatileEffect::Endure => enc.write_u8(17),
        VolatileEffect::SmackDown => enc.write_u8(18),
        VolatileEffect::MagnetRise => enc.write_u8(19),
        VolatileEffect::FairyLock => enc.write_u8(20),
        VolatileEffect::Octolock => enc.write_u8(21),
    }
}

fn decode_volatile_effect(dec: &mut Decoder<'_>, dex: &Dex) -> Result<VolatileEffect, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(VolatileEffect::Substitute),
        1 => Ok(VolatileEffect::PartiallyTrapped(decode_move_id(dec, dex)?)),
        2 => Ok(VolatileEffect::Trapped),
        3 => Ok(VolatileEffect::NoRetreat),
        4 => Ok(VolatileEffect::LeechSeed),
        5 => Ok(VolatileEffect::Yawn),
        6 => Ok(VolatileEffect::Curse),
        7 => Ok(VolatileEffect::PerishSong),
        8 => Ok(VolatileEffect::DestinyBond),
        9 => Ok(VolatileEffect::Attract),
        10 => Ok(VolatileEffect::Torment),
        11 => Ok(VolatileEffect::SaltCure),
        12 => Ok(VolatileEffect::SyrupBomb),
        13 => Ok(VolatileEffect::ThroatChop),
        14 => Ok(VolatileEffect::HealBlock),
        15 => Ok(VolatileEffect::Imprison),
        16 => Ok(VolatileEffect::GlaiveRush),
        17 => Ok(VolatileEffect::Endure),
        18 => Ok(VolatileEffect::SmackDown),
        19 => Ok(VolatileEffect::MagnetRise),
        20 => Ok(VolatileEffect::FairyLock),
        21 => Ok(VolatileEffect::Octolock),
        _ => Err(CheckpointError::InvalidData("invalid VolatileEffect")),
    }
}

fn encode_line_arg(enc: &mut Encoder, a: LineArg) {
    match a {
        LineArg::Move(m) => {
            enc.write_u8(0);
            encode_move_id(enc, m);
        }
        LineArg::Item(i) => {
            enc.write_u8(1);
            encode_item_id(enc, i);
        }
        LineArg::Ability(a) => {
            enc.write_u8(2);
            encode_ability_id(enc, a);
        }
        LineArg::Species(s) => {
            enc.write_u8(3);
            encode_species_id(enc, s);
        }
        LineArg::Type(t) => {
            enc.write_u8(4);
            encode_type(enc, t);
        }
        LineArg::Actor(a) => {
            enc.write_u8(5);
            encode_actor(enc, a);
        }
        LineArg::Text(s) => {
            enc.write_u8(6);
            enc.write_str(s);
        }
    }
}

fn decode_line_arg(dec: &mut Decoder<'_>, dex: &Dex) -> Result<LineArg, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(LineArg::Move(decode_move_id(dec, dex)?)),
        1 => Ok(LineArg::Item(decode_item_id(dec, dex)?)),
        2 => Ok(LineArg::Ability(decode_ability_id(dec, dex)?)),
        3 => Ok(LineArg::Species(decode_species_id(dec, dex)?)),
        4 => Ok(LineArg::Type(decode_type(dec)?)),
        5 => Ok(LineArg::Actor(decode_actor(dec, dex)?)),
        6 => Ok(LineArg::Text(intern_event_text(dec.read_str()?)?)),
        _ => Err(CheckpointError::InvalidData("invalid LineArg")),
    }
}

fn encode_ability_note(enc: &mut Encoder, n: AbilityNote) {
    match n {
        AbilityNote::None => enc.write_u8(0),
        AbilityNote::Boost => enc.write_u8(1),
        AbilityNote::Replaced(a) => {
            enc.write_u8(2);
            encode_ability_id(enc, a);
        }
    }
}

fn decode_ability_note(dec: &mut Decoder<'_>, dex: &Dex) -> Result<AbilityNote, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(AbilityNote::None),
        1 => Ok(AbilityNote::Boost),
        2 => Ok(AbilityNote::Replaced(decode_ability_id(dec, dex)?)),
        _ => Err(CheckpointError::InvalidData("invalid AbilityNote")),
    }
}

fn encode_item_end_note(enc: &mut Encoder, n: ItemEndNote) {
    match n {
        ItemEndNote::None => enc.write_u8(0),
        ItemEndNote::Eat => enc.write_u8(1),
        ItemEndNote::Weaken => enc.write_u8(2),
        ItemEndNote::Gem => enc.write_u8(3),
        ItemEndNote::Silent => enc.write_u8(4),
        ItemEndNote::StealEat(m) => {
            enc.write_u8(5);
            encode_move_id(enc, m);
        }
        ItemEndNote::GemMove(m) => {
            enc.write_u8(6);
            encode_move_id(enc, m);
        }
    }
}

fn decode_item_end_note(dec: &mut Decoder<'_>, dex: &Dex) -> Result<ItemEndNote, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(ItemEndNote::None),
        1 => Ok(ItemEndNote::Eat),
        2 => Ok(ItemEndNote::Weaken),
        3 => Ok(ItemEndNote::Gem),
        4 => Ok(ItemEndNote::Silent),
        5 => Ok(ItemEndNote::StealEat(decode_move_id(dec, dex)?)),
        6 => Ok(ItemEndNote::GemMove(decode_move_id(dec, dex)?)),
        _ => Err(CheckpointError::InvalidData("invalid ItemEndNote")),
    }
}

fn encode_fail_note(enc: &mut Encoder, n: FailNote) {
    enc.write_u8(match n {
        FailNote::None => 0,
        FailNote::Forme => 1,
        FailNote::Weak => 2,
    });
}

fn decode_fail_note(dec: &mut Decoder<'_>) -> Result<FailNote, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(FailNote::None),
        1 => Ok(FailNote::Forme),
        2 => Ok(FailNote::Weak),
        _ => Err(CheckpointError::InvalidData("invalid FailNote")),
    }
}

fn encode_move_attr(enc: &mut Encoder, attr: MoveAttr) {
    match attr {
        MoveAttr::Still => enc.write_u8(0),
        MoveAttr::Miss => enc.write_u8(1),
        MoveAttr::NoTarget => enc.write_u8(2),
        MoveAttr::Spread(s) => {
            let SpreadSlots { slots, len } = s;
            enc.write_u8(3);
            enc.write_u8(len);
            for &p in &slots[..len as usize] {
                encode_position(enc, p);
            }
        }
        MoveAttr::Anim(anim) => {
            enc.write_u8(4);
            match anim {
                MoveAnim::FickleBeamAllOut => enc.write_u8(0),
                MoveAnim::IvyCudgel(t) => {
                    enc.write_u8(1);
                    encode_type(enc, t);
                }
                MoveAnim::ShellSideArm(c) => {
                    enc.write_u8(2);
                    encode_move_category(enc, c);
                }
                MoveAnim::TeraBlast(t) => {
                    enc.write_u8(3);
                    encode_type(enc, t);
                }
            }
        }
    }
}

fn decode_move_attr(dec: &mut Decoder<'_>) -> Result<MoveAttr, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(MoveAttr::Still),
        1 => Ok(MoveAttr::Miss),
        2 => Ok(MoveAttr::NoTarget),
        3 => {
            let len = dec.read_u8()?;
            if len > 3 {
                return Err(CheckpointError::InvalidData("SpreadSlots len > 3"));
            }
            let mut slots = [crate::state::Position::default(); 3];
            for slot in slots.iter_mut().take(len as usize) {
                *slot = decode_position(dec)?;
            }
            Ok(MoveAttr::Spread(SpreadSlots { slots, len }))
        }
        4 => Ok(MoveAttr::Anim(match dec.read_u8()? {
            0 => MoveAnim::FickleBeamAllOut,
            1 => MoveAnim::IvyCudgel(decode_type(dec)?),
            2 => MoveAnim::ShellSideArm(decode_move_category(dec)?),
            3 => MoveAnim::TeraBlast(decode_type(dec)?),
            _ => return Err(CheckpointError::InvalidData("invalid MoveAnim")),
        })),
        _ => Err(CheckpointError::InvalidData("invalid MoveAttr")),
    }
}

fn encode_hint(enc: &mut Encoder, h: Hint) {
    match h {
        Hint::OnlyForme(m) => {
            enc.write_u8(0);
            encode_move_id(enc, m);
        }
        Hint::FirstTurnOnly(m) => {
            enc.write_u8(1);
            encode_move_id(enc, m);
        }
        Hint::PsychicTerrainAirborne => enc.write_u8(2),
        Hint::GroundedDoubled(m) => {
            enc.write_u8(3);
            encode_move_id(enc, m);
        }
        Hint::TeraRoost => enc.write_u8(4),
        Hint::WonderRoomDefense { move_id, special } => {
            enc.write_u8(5);
            encode_move_id(enc, move_id);
            enc.write_bool(special);
        }
        Hint::DarkPrankster => enc.write_u8(6),
        Hint::ShellSideArm(c) => {
            enc.write_u8(7);
            encode_move_category(enc, c);
        }
        Hint::FutureMoveTurnLimit => enc.write_u8(8),
        Hint::FutureMoveMissed { move_id, fainted } => {
            enc.write_u8(9);
            encode_move_id(enc, move_id);
            enc.write_bool(fainted);
        }
        Hint::WishTurnLimit(turn) => {
            enc.write_u8(10);
            enc.write_u16(turn);
        }
        Hint::FutureMoveStuck => enc.write_u8(11),
        Hint::WishStuck => enc.write_u8(12),
        Hint::CantUseTwice(m) => {
            enc.write_u8(13);
            encode_move_id(enc, m);
        }
        Hint::TransformMimicry => enc.write_u8(14),
        Hint::SwitchAlreadyIn => enc.write_u8(15),
        Hint::SwitchAtZeroHp => enc.write_u8(16),
        Hint::SkillSwapAllies => enc.write_u8(17),
        Hint::StockpileTracking => enc.write_u8(18),
        Hint::SleepClauseMod => enc.write_u8(19),
        Hint::IllusionLevelMod => enc.write_u8(20),
    }
}

fn decode_hint(dec: &mut Decoder<'_>, dex: &Dex) -> Result<Hint, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(Hint::OnlyForme(decode_move_id(dec, dex)?)),
        1 => Ok(Hint::FirstTurnOnly(decode_move_id(dec, dex)?)),
        2 => Ok(Hint::PsychicTerrainAirborne),
        3 => Ok(Hint::GroundedDoubled(decode_move_id(dec, dex)?)),
        4 => Ok(Hint::TeraRoost),
        5 => Ok(Hint::WonderRoomDefense { move_id: decode_move_id(dec, dex)?, special: dec.read_bool()? }),
        6 => Ok(Hint::DarkPrankster),
        7 => Ok(Hint::ShellSideArm(decode_move_category(dec)?)),
        8 => Ok(Hint::FutureMoveTurnLimit),
        9 => Ok(Hint::FutureMoveMissed { move_id: decode_move_id(dec, dex)?, fainted: dec.read_bool()? }),
        10 => Ok(Hint::WishTurnLimit(dec.read_u16()?)),
        11 => Ok(Hint::FutureMoveStuck),
        12 => Ok(Hint::WishStuck),
        13 => Ok(Hint::CantUseTwice(decode_move_id(dec, dex)?)),
        14 => Ok(Hint::TransformMimicry),
        15 => Ok(Hint::SwitchAlreadyIn),
        16 => Ok(Hint::SwitchAtZeroHp),
        17 => Ok(Hint::SkillSwapAllies),
        18 => Ok(Hint::StockpileTracking),
        19 => Ok(Hint::SleepClauseMod),
        20 => Ok(Hint::IllusionLevelMod),
        _ => Err(CheckpointError::InvalidData("invalid Hint")),
    }
}

fn encode_message(enc: &mut Encoder, m: Message) {
    match m {
        Message::NaturalCure { side, cured } => {
            enc.write_u8(0);
            encode_side_id(enc, side);
            enc.write_u8(cured);
        }
        Message::TurnLimit { limit } => {
            enc.write_u8(1);
            enc.write_u16(limit);
        }
        Message::AutoTieWarning { turns_left, limit } => {
            enc.write_u8(2);
            enc.write_u16(turns_left);
            enc.write_u16(limit);
        }
        Message::BerryCycling { loser } => {
            enc.write_u8(3);
            encode_side_id(enc, loser);
        }
        Message::BerryCyclingBoth => enc.write_u8(4),
        Message::SleepClauseMod => enc.write_u8(5),
    }
}

fn decode_message(dec: &mut Decoder<'_>) -> Result<Message, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(Message::NaturalCure { side: decode_side_id(dec)?, cured: dec.read_u8()? }),
        1 => Ok(Message::TurnLimit { limit: dec.read_u16()? }),
        2 => Ok(Message::AutoTieWarning { turns_left: dec.read_u16()?, limit: dec.read_u16()? }),
        3 => Ok(Message::BerryCycling { loser: decode_side_id(dec)? }),
        4 => Ok(Message::BerryCyclingBoth),
        5 => Ok(Message::SleepClauseMod),
        _ => Err(CheckpointError::InvalidData("invalid Message")),
    }
}

fn encode_event(enc: &mut Encoder, ev: &BattleEvent) {
    match *ev {
        BattleEvent::Poke { side, species, level, gender } => {
            enc.write_u8(0);
            encode_side_id(enc, side);
            encode_species_id(enc, species);
            enc.write_u8(level);
            encode_gender(enc, gender);
        }
        BattleEvent::TeamPreview { bring } => {
            enc.write_u8(1);
            enc.write_opt(bring, Encoder::write_u8);
        }
        BattleEvent::Start => enc.write_u8(2),
        BattleEvent::Turn { turn } => {
            enc.write_u8(3);
            enc.write_u16(turn);
        }
        BattleEvent::Switch { actor, team_index, level, hp, max_hp, status, tera, from, shown, gender } => {
            enc.write_u8(4);
            encode_actor(enc, actor);
            enc.write_u8(team_index);
            enc.write_u8(level);
            enc.write_u16(hp);
            enc.write_u16(max_hp);
            encode_status(enc, status);
            enc.write_opt(tera, encode_type);
            enc.write_opt(from, encode_move_id);
            enc.write_opt(shown, encode_species_id);
            encode_gender(enc, gender);
        }
        BattleEvent::Drag { actor, team_index, level, hp, max_hp, status, tera, shown, gender } => {
            enc.write_u8(5);
            encode_actor(enc, actor);
            enc.write_u8(team_index);
            enc.write_u8(level);
            enc.write_u16(hp);
            enc.write_u16(max_hp);
            encode_status(enc, status);
            enc.write_opt(tera, encode_type);
            enc.write_opt(shown, encode_species_id);
            encode_gender(enc, gender);
        }
        BattleEvent::Move { user, move_id, target, from } => {
            enc.write_u8(6);
            encode_actor(enc, user);
            encode_move_id(enc, move_id);
            enc.write_opt(target, encode_actor);
            enc.write_opt(from, encode_move_from);
        }
        BattleEvent::Damage { target, hp, max_hp, status, source } => {
            enc.write_u8(7);
            encode_actor(enc, target);
            enc.write_u16(hp);
            enc.write_u16(max_hp);
            encode_status(enc, status);
            encode_damage_source(enc, source);
        }
        BattleEvent::Heal { target, hp, max_hp, status, source } => {
            enc.write_u8(8);
            encode_actor(enc, target);
            enc.write_u16(hp);
            enc.write_u16(max_hp);
            encode_status(enc, status);
            encode_heal_source(enc, source);
        }
        BattleEvent::Crit { target } => {
            enc.write_u8(9);
            encode_actor(enc, target);
        }
        BattleEvent::SuperEffective { target, level } => {
            enc.write_u8(10);
            encode_actor(enc, target);
            enc.write_u8(level);
        }
        BattleEvent::Resisted { target, level } => {
            enc.write_u8(11);
            encode_actor(enc, target);
            enc.write_u8(level);
        }
        BattleEvent::Immune { target } => {
            enc.write_u8(12);
            encode_actor(enc, target);
        }
        BattleEvent::OhkoImmune { target } => {
            enc.write_u8(13);
            encode_actor(enc, target);
        }
        BattleEvent::HitCount { target, hits } => {
            enc.write_u8(14);
            encode_actor(enc, target);
            enc.write_u8(hits);
        }
        BattleEvent::Ohko => enc.write_u8(15),
        BattleEvent::Miss { user, target } => {
            enc.write_u8(16);
            encode_actor(enc, user);
            encode_actor(enc, target);
        }
        BattleEvent::Boost { target, stat, amount } => {
            enc.write_u8(17);
            encode_actor(enc, target);
            encode_boost_id(enc, stat);
            enc.write_u8(amount);
        }
        BattleEvent::Unboost { target, stat, amount } => {
            enc.write_u8(18);
            encode_actor(enc, target);
            encode_boost_id(enc, stat);
            enc.write_u8(amount);
        }
        BattleEvent::Fail { user } => {
            enc.write_u8(19);
            encode_actor(enc, user);
        }
        BattleEvent::HealFail { target } => {
            enc.write_u8(20);
            encode_actor(enc, target);
        }
        BattleEvent::NoTarget { user } => {
            enc.write_u8(21);
            encode_actor(enc, user);
        }
        BattleEvent::StruggleStart { actor } => {
            enc.write_u8(22);
            encode_actor(enc, actor);
        }
        BattleEvent::ProtectStart { actor, move_id } => {
            enc.write_u8(23);
            encode_actor(enc, actor);
            encode_move_id(enc, move_id);
        }
        BattleEvent::Protected { target } => {
            enc.write_u8(24);
            encode_actor(enc, target);
        }
        BattleEvent::ProtectionBroken { target, move_id } => {
            enc.write_u8(25);
            encode_actor(enc, target);
            encode_move_id(enc, move_id);
        }
        BattleEvent::Terastallize { actor, ty } => {
            enc.write_u8(26);
            encode_actor(enc, actor);
            encode_type(enc, ty);
        }
        BattleEvent::StatusStart { target, status, from_move } => {
            enc.write_u8(27);
            encode_actor(enc, target);
            encode_status(enc, status);
            enc.write_opt(from_move, encode_move_id);
        }
        BattleEvent::CureStatus { target, status, from_move } => {
            enc.write_u8(28);
            encode_actor(enc, target);
            encode_status(enc, status);
            enc.write_opt(from_move, encode_move_id);
        }
        BattleEvent::StatusCant { actor, status } => {
            enc.write_u8(29);
            encode_actor(enc, actor);
            encode_status(enc, status);
        }
        BattleEvent::StatusFail { target, status } => {
            enc.write_u8(30);
            encode_actor(enc, target);
            encode_status(enc, status);
        }
        BattleEvent::Cant { actor, reason } => {
            enc.write_u8(31);
            encode_actor(enc, actor);
            encode_cant_reason(enc, reason);
        }
        BattleEvent::VolatileStart { actor, volatile, move_id } => {
            enc.write_u8(32);
            encode_actor(enc, actor);
            encode_volatile(enc, volatile);
            enc.write_opt(move_id, encode_move_id);
        }
        BattleEvent::VolatileEnd { actor, volatile } => {
            enc.write_u8(33);
            encode_actor(enc, actor);
            encode_volatile(enc, volatile);
        }
        BattleEvent::VolatileActivate { actor, volatile } => {
            enc.write_u8(34);
            encode_actor(enc, actor);
            encode_volatile(enc, volatile);
        }
        BattleEvent::MustRecharge { actor } => {
            enc.write_u8(35);
            encode_actor(enc, actor);
        }
        BattleEvent::Faint { actor } => {
            enc.write_u8(36);
            encode_actor(enc, actor);
        }
        BattleEvent::Weather { weather, upkeep } => {
            enc.write_u8(37);
            enc.write_opt(weather, encode_weather);
            enc.write_bool(upkeep);
        }
        BattleEvent::FieldStart { effect, of } => {
            enc.write_u8(38);
            encode_field_effect(enc, effect);
            enc.write_opt(of, encode_actor);
        }
        BattleEvent::FieldEnd { effect } => {
            enc.write_u8(39);
            encode_field_effect(enc, effect);
        }
        BattleEvent::SideStart { side, condition } => {
            enc.write_u8(40);
            encode_side_id(enc, side);
            encode_side_condition(enc, condition);
        }
        BattleEvent::SideEnd { side, condition } => {
            enc.write_u8(41);
            encode_side_id(enc, side);
            encode_side_condition(enc, condition);
        }
        BattleEvent::TerrainActivate { target, terrain } => {
            enc.write_u8(42);
            encode_actor(enc, target);
            encode_terrain(enc, terrain);
        }
        BattleEvent::MoveFail { user, move_id, note } => {
            enc.write_u8(43);
            encode_actor(enc, user);
            encode_move_id(enc, move_id);
            encode_fail_note(enc, note);
        }
        BattleEvent::Prepare { user, move_id } => {
            enc.write_u8(44);
            encode_actor(enc, user);
            encode_move_id(enc, move_id);
        }
        BattleEvent::ChargeStart { actor, move_id } => {
            enc.write_u8(45);
            encode_actor(enc, actor);
            encode_move_id(enc, move_id);
        }
        BattleEvent::LostFocus { actor } => {
            enc.write_u8(46);
            encode_actor(enc, actor);
        }
        BattleEvent::FatigueConfusion { actor } => {
            enc.write_u8(47);
            encode_actor(enc, actor);
        }
        BattleEvent::UproarStart { actor, upkeep } => {
            enc.write_u8(48);
            encode_actor(enc, actor);
            enc.write_bool(upkeep);
        }
        BattleEvent::UproarEnd { actor } => {
            enc.write_u8(49);
            encode_actor(enc, actor);
        }
        BattleEvent::UproarPreventsSleep { target, own } => {
            enc.write_u8(50);
            encode_actor(enc, target);
            enc.write_bool(own);
        }
        BattleEvent::FutureMoveStart { user, move_id } => {
            enc.write_u8(51);
            encode_actor(enc, user);
            encode_move_id(enc, move_id);
        }
        BattleEvent::FutureMoveEnd { target, move_id } => {
            enc.write_u8(52);
            encode_actor(enc, target);
            encode_move_id(enc, move_id);
        }
        BattleEvent::EffectStart { actor, effect, of, from } => {
            enc.write_u8(53);
            encode_actor(enc, actor);
            encode_volatile_effect(enc, effect);
            enc.write_opt(of, encode_actor);
            enc.write_opt(from, encode_move_id);
        }
        BattleEvent::EffectEnd { actor, effect, silent } => {
            enc.write_u8(54);
            encode_actor(enc, actor);
            encode_volatile_effect(enc, effect);
            enc.write_bool(silent);
        }
        BattleEvent::EffectEndFrom { actor, effect, move_id, of } => {
            enc.write_u8(55);
            encode_actor(enc, actor);
            encode_volatile_effect(enc, effect);
            encode_move_id(enc, move_id);
            encode_actor(enc, of);
        }
        BattleEvent::EffectActivate { actor, effect, of } => {
            enc.write_u8(56);
            encode_actor(enc, actor);
            encode_volatile_effect(enc, effect);
            enc.write_opt(of, encode_actor);
        }
        BattleEvent::EffectCant { actor, effect, move_id } => {
            enc.write_u8(57);
            encode_actor(enc, actor);
            encode_volatile_effect(enc, effect);
            enc.write_opt(move_id, encode_move_id);
        }
        BattleEvent::EffectDamage { target, hp, max_hp, status, effect, of } => {
            enc.write_u8(58);
            encode_actor(enc, target);
            enc.write_u16(hp);
            enc.write_u16(max_hp);
            encode_status(enc, status);
            encode_volatile_effect(enc, effect);
            enc.write_opt(of, encode_actor);
        }
        BattleEvent::EffectHeal { target, hp, max_hp, status, effect } => {
            enc.write_u8(59);
            encode_actor(enc, target);
            enc.write_u16(hp);
            enc.write_u16(max_hp);
            encode_status(enc, status);
            encode_volatile_effect(enc, effect);
        }
        BattleEvent::PerishCount { actor, count, silent } => {
            enc.write_u8(60);
            encode_actor(enc, actor);
            enc.write_u8(count);
            enc.write_bool(silent);
        }
        BattleEvent::FieldActivate { effect } => {
            enc.write_u8(61);
            encode_volatile_effect(enc, effect);
        }
        BattleEvent::GuardStart { actor, condition } => {
            enc.write_u8(62);
            encode_actor(enc, actor);
            encode_side_condition(enc, condition);
        }
        BattleEvent::HazardEnd { side, condition, from, of } => {
            enc.write_u8(63);
            encode_side_id(enc, side);
            encode_side_condition(enc, condition);
            enc.write_opt(from, encode_move_id);
            enc.write_opt(of, encode_actor);
        }
        BattleEvent::ToxicSpikesAbsorbed { side, of } => {
            enc.write_u8(64);
            encode_side_id(enc, side);
            encode_actor(enc, of);
        }
        BattleEvent::ConditionDamage { target, hp, max_hp, status, condition } => {
            enc.write_u8(65);
            encode_actor(enc, target);
            enc.write_u16(hp);
            enc.write_u16(max_hp);
            encode_status(enc, status);
            encode_side_condition(enc, condition);
        }
        BattleEvent::MoveHeal { target, hp, max_hp, status, move_id } => {
            enc.write_u8(66);
            encode_actor(enc, target);
            enc.write_u16(hp);
            enc.write_u16(max_hp);
            encode_status(enc, status);
            encode_move_id(enc, move_id);
        }
        BattleEvent::WishHeal { target, hp, max_hp, status, wisher, wisher_id } => {
            enc.write_u8(67);
            encode_actor(enc, target);
            enc.write_u16(hp);
            enc.write_u16(max_hp);
            encode_status(enc, status);
            encode_species_id(enc, wisher);
            enc.write_u8(wisher_id);
        }
        BattleEvent::ClearAllBoost => enc.write_u8(68),
        BattleEvent::SwapSideConditions => enc.write_u8(69),
        BattleEvent::GravityCant { actor, move_id } => {
            enc.write_u8(70);
            encode_actor(enc, actor);
            encode_move_id(enc, move_id);
        }
        BattleEvent::MagicRoomEnd { of } => {
            enc.write_u8(71);
            encode_actor(enc, of);
        }
        BattleEvent::PledgeWaiting { user, ally } => {
            enc.write_u8(72);
            encode_actor(enc, user);
            encode_actor(enc, ally);
        }
        BattleEvent::PledgeCombine => enc.write_u8(73),
        BattleEvent::SetBoost { target, stat, stage, move_id } => {
            enc.write_u8(74);
            encode_actor(enc, target);
            encode_boost_id(enc, stat);
            enc.write_i8(stage);
            encode_move_id(enc, move_id);
        }
        BattleEvent::SetHp { target, hp, max_hp, status, silent } => {
            enc.write_u8(75);
            encode_actor(enc, target);
            enc.write_u16(hp);
            enc.write_u16(max_hp);
            encode_status(enc, status);
            enc.write_bool(silent);
        }
        BattleEvent::CopyBoost { source, target } => {
            enc.write_u8(76);
            encode_actor(enc, source);
            encode_actor(enc, target);
        }
        BattleEvent::SwapBoost { source, target, move_id } => {
            enc.write_u8(77);
            encode_actor(enc, source);
            encode_actor(enc, target);
            encode_move_id(enc, move_id);
        }
        BattleEvent::InvertBoost { target } => {
            enc.write_u8(78);
            encode_actor(enc, target);
        }
        BattleEvent::ClearBoost { target } => {
            enc.write_u8(79);
            encode_actor(enc, target);
        }
        BattleEvent::MoveActivate { actor, move_id, of } => {
            enc.write_u8(80);
            encode_actor(enc, actor);
            encode_move_id(enc, move_id);
            enc.write_opt(of, encode_actor);
        }
        BattleEvent::PpDrain { target, move_id, amount } => {
            enc.write_u8(81);
            encode_actor(enc, target);
            encode_move_id(enc, move_id);
            enc.write_u8(amount);
        }
        BattleEvent::TypeChange { target, types, silent } => {
            enc.write_u8(82);
            encode_actor(enc, target);
            encode_type_set(enc, types);
            enc.write_bool(silent);
        }
        BattleEvent::TypeCopy { target, of } => {
            enc.write_u8(83);
            encode_actor(enc, target);
            encode_actor(enc, of);
        }
        BattleEvent::TypeAdd { target, ty, move_id } => {
            enc.write_u8(84);
            encode_actor(enc, target);
            encode_type(enc, ty);
            enc.write_opt(move_id, encode_move_id);
        }
        BattleEvent::ManipulationStart { actor, volatile, silent } => {
            enc.write_u8(85);
            encode_actor(enc, actor);
            encode_manipulation_volatile(enc, volatile);
            enc.write_bool(silent);
        }
        BattleEvent::ManipulationEnd { actor, volatile, silent } => {
            enc.write_u8(86);
            encode_actor(enc, actor);
            encode_manipulation_volatile(enc, volatile);
            enc.write_bool(silent);
        }
        BattleEvent::SingleTurn { actor, move_id } => {
            enc.write_u8(87);
            encode_actor(enc, actor);
            encode_move_id(enc, move_id);
        }
        BattleEvent::Nothing => enc.write_u8(88),
        BattleEvent::ManipulationHeal { target, hp, max_hp, status, from } => {
            enc.write_u8(89);
            encode_actor(enc, target);
            enc.write_u16(hp);
            enc.write_u16(max_hp);
            encode_status(enc, status);
            enc.write_opt(from, encode_manipulation_volatile);
        }
        BattleEvent::MoveNull { user, move_id, from } => {
            enc.write_u8(90);
            encode_actor(enc, user);
            encode_move_id(enc, move_id);
            enc.write_opt(from, encode_move_from);
        }
        BattleEvent::CantNoPp { actor, move_id } => {
            enc.write_u8(91);
            encode_actor(enc, actor);
            enc.write_opt(move_id, encode_move_id);
        }
        BattleEvent::Swap { actor, slot, move_id } => {
            enc.write_u8(92);
            encode_actor(enc, actor);
            enc.write_u8(slot);
            encode_move_id(enc, move_id);
        }
        BattleEvent::ActivateMove { target, move_id, about, amount } => {
            enc.write_u8(93);
            encode_actor(enc, target);
            encode_move_id(enc, move_id);
            enc.write_opt(about, encode_move_id);
            enc.write_u8(amount);
        }
        BattleEvent::MoveSingleTurn { target, move_id, of } => {
            enc.write_u8(94);
            encode_actor(enc, target);
            encode_move_id(enc, move_id);
            enc.write_opt(of, encode_actor);
        }
        BattleEvent::Transform { actor, target } => {
            enc.write_u8(95);
            encode_actor(enc, actor);
            encode_actor(enc, target);
        }
        BattleEvent::MimicStart { actor, move_id } => {
            enc.write_u8(96);
            encode_actor(enc, actor);
            encode_move_id(enc, move_id);
        }
        BattleEvent::TypeChangeSilent { actor, types } => {
            enc.write_u8(97);
            encode_actor(enc, actor);
            encode_type_set(enc, types);
        }
        BattleEvent::AbilityShow { actor, ability, note, cause } => {
            enc.write_u8(98);
            encode_actor(enc, actor);
            encode_ability_id(enc, ability);
            encode_ability_note(enc, note);
            enc.write_opt(cause, encode_cause);
        }
        BattleEvent::ItemShow { actor, item, cause } => {
            enc.write_u8(99);
            encode_actor(enc, actor);
            encode_item_id(enc, item);
            enc.write_opt(cause, encode_cause);
        }
        BattleEvent::ItemEnd { actor, item, note, from, of } => {
            enc.write_u8(100);
            encode_actor(enc, actor);
            encode_item_id(enc, item);
            encode_item_end_note(enc, note);
            enc.write_opt(from, encode_effect_name);
            enc.write_opt(of, encode_actor);
        }
        BattleEvent::FlingNoItem { actor } => {
            enc.write_u8(101);
            encode_actor(enc, actor);
        }
        BattleEvent::BoostFrom { target, stat, amount, unboost, cause } => {
            enc.write_u8(102);
            encode_actor(enc, target);
            encode_boost_id(enc, stat);
            enc.write_u8(amount);
            enc.write_bool(unboost);
            encode_cause(enc, cause);
        }
        BattleEvent::StatusFrom { target, status, cause } => {
            enc.write_u8(103);
            encode_actor(enc, target);
            encode_status(enc, status);
            encode_cause(enc, cause);
        }
        BattleEvent::CureStatusFrom { target, status, cause, silent } => {
            enc.write_u8(104);
            encode_actor(enc, target);
            encode_status(enc, status);
            encode_cause(enc, cause);
            enc.write_bool(silent);
        }
        BattleEvent::ImmuneFrom { target, detail, cause } => {
            enc.write_u8(105);
            encode_actor(enc, target);
            enc.write_opt(detail, encode_line_arg);
            encode_cause(enc, cause);
        }
        BattleEvent::FailFrom { target, what, detail, cause } => {
            enc.write_u8(106);
            encode_actor(enc, target);
            encode_line_arg(enc, what);
            enc.write_opt(detail, encode_line_arg);
            encode_cause(enc, cause);
        }
        BattleEvent::WeatherFrom { weather, cause } => {
            enc.write_u8(107);
            encode_weather(enc, weather);
            encode_cause(enc, cause);
        }
        BattleEvent::FieldStartFrom { effect, cause } => {
            enc.write_u8(108);
            encode_field_effect(enc, effect);
            encode_cause(enc, cause);
        }
        BattleEvent::ActivateEffect { actor, effect, args, of } => {
            enc.write_u8(109);
            encode_actor(enc, actor);
            encode_effect_name(enc, effect);
            for a in args {
                enc.write_opt(a, encode_line_arg);
            }
            enc.write_opt(of, encode_actor);
        }
        BattleEvent::EffectStartEnd { actor, start, what, effect, cause, silent } => {
            enc.write_u8(110);
            encode_actor(enc, actor);
            enc.write_bool(start);
            encode_line_arg(enc, what);
            enc.write_opt(effect, encode_effect_name);
            enc.write_opt(cause, encode_cause);
            enc.write_bool(silent);
        }
        BattleEvent::Block { actor, effect, arg, of } => {
            enc.write_u8(111);
            encode_actor(enc, actor);
            encode_effect_name(enc, effect);
            enc.write_opt(arg, encode_line_arg);
            enc.write_opt(of, encode_actor);
        }
        BattleEvent::CantFrom { actor, effect, move_id, of } => {
            enc.write_u8(112);
            encode_actor(enc, actor);
            encode_effect_name(enc, effect);
            enc.write_opt(move_id, encode_move_id);
            enc.write_opt(of, encode_actor);
        }
        BattleEvent::FormeChange { actor, species, msg, cause } => {
            enc.write_u8(113);
            encode_actor(enc, actor);
            encode_species_id(enc, species);
            enc.write_bool(msg);
            enc.write_opt(cause, encode_cause);
        }
        BattleEvent::DetailsChange { actor, species, level, tera, silent, gender } => {
            enc.write_u8(114);
            encode_actor(enc, actor);
            encode_species_id(enc, species);
            enc.write_u8(level);
            enc.write_opt(tera, encode_type);
            enc.write_bool(silent);
            encode_gender(enc, gender);
        }
        BattleEvent::HealSilent { target, hp, max_hp, status } => {
            enc.write_u8(115);
            encode_actor(enc, target);
            enc.write_u16(hp);
            enc.write_u16(max_hp);
            encode_status(enc, status);
        }
        BattleEvent::WeatherActivate { weather } => {
            enc.write_u8(116);
            encode_weather(enc, weather);
        }
        BattleEvent::ClearNegativeBoost { target, silent } => {
            enc.write_u8(117);
            encode_actor(enc, target);
            enc.write_bool(silent);
        }
        BattleEvent::ClearPositiveBoost { target, source, move_id } => {
            enc.write_u8(118);
            encode_actor(enc, target);
            encode_actor(enc, source);
            encode_move_id(enc, move_id);
        }
        BattleEvent::ClearBoostFrom { target, cause } => {
            enc.write_u8(119);
            encode_actor(enc, target);
            encode_cause(enc, cause);
        }
        BattleEvent::CopyBoostFrom { source, target, cause } => {
            enc.write_u8(120);
            encode_actor(enc, source);
            encode_actor(enc, target);
            encode_cause(enc, cause);
        }
        BattleEvent::TypeChangeFrom { target, types, cause } => {
            enc.write_u8(121);
            encode_actor(enc, target);
            encode_type_set(enc, types);
            encode_cause(enc, cause);
        }
        BattleEvent::TransformFrom { actor, target, cause } => {
            enc.write_u8(122);
            encode_actor(enc, actor);
            encode_actor(enc, target);
            encode_cause(enc, cause);
        }
        BattleEvent::WeatherFail { source, effect, weather } => {
            enc.write_u8(123);
            encode_actor(enc, source);
            encode_effect_name(enc, effect);
            encode_weather(enc, weather);
        }
        BattleEvent::WeatherMoveFail { user, move_id, weather } => {
            enc.write_u8(124);
            encode_actor(enc, user);
            encode_move_id(enc, move_id);
            encode_weather(enc, weather);
        }
        BattleEvent::FormeChangeSilent { actor, species, cause } => {
            enc.write_u8(125);
            encode_actor(enc, actor);
            encode_species_id(enc, species);
            encode_cause(enc, cause);
        }
        BattleEvent::ActivateSource { actor, ability } => {
            enc.write_u8(126);
            encode_actor(enc, actor);
            encode_ability_id(enc, ability);
        }
        BattleEvent::AbilityNamed { actor, name } => {
            enc.write_u8(127);
            encode_actor(enc, actor);
            enc.write_str(name);
        }
        BattleEvent::HealFromSilent { target, hp, max_hp, status, cause } => {
            enc.write_u8(128);
            encode_actor(enc, target);
            enc.write_u16(hp);
            enc.write_u16(max_hp);
            encode_status(enc, status);
            encode_cause(enc, cause);
        }
        BattleEvent::ZBroken { target } => {
            enc.write_u8(129);
            encode_actor(enc, target);
        }
        BattleEvent::StartFrom { actor, what, arg, cause } => {
            enc.write_u8(130);
            encode_actor(enc, actor);
            enc.write_str(what);
            enc.write_opt(arg, encode_line_arg);
            encode_cause(enc, cause);
        }
        BattleEvent::SetBoostFrom { target, stat, stage, cause } => {
            enc.write_u8(131);
            encode_actor(enc, target);
            encode_boost_id(enc, stat);
            enc.write_i8(stage);
            encode_cause(enc, cause);
        }
        BattleEvent::SkillSwapActivate { source, abilities, of } => {
            enc.write_u8(132);
            encode_actor(enc, source);
            enc.write_opt(abilities, |enc, (a, b)| {
                encode_ability_id(enc, a);
                encode_ability_id(enc, b);
            });
            encode_actor(enc, of);
        }
        BattleEvent::FailBy { target, cause } => {
            enc.write_u8(133);
            encode_actor(enc, target);
            encode_cause(enc, cause);
        }
        BattleEvent::AbilityReplaced { holder, ability, target, old } => {
            enc.write_u8(134);
            encode_actor(enc, holder);
            encode_ability_id(enc, ability);
            encode_actor(enc, target);
            encode_ability_id(enc, old);
        }
        BattleEvent::AbilityEnd { actor } => {
            enc.write_u8(135);
            encode_actor(enc, actor);
        }
        BattleEvent::SkillSwap { source, target, abilities } => {
            enc.write_u8(136);
            encode_actor(enc, source);
            encode_actor(enc, target);
            enc.write_opt(abilities, |enc, (a, b)| {
                encode_ability_id(enc, a);
                encode_ability_id(enc, b);
            });
        }
        BattleEvent::MoveFieldActivate { move_id } => {
            enc.write_u8(137);
            encode_move_id(enc, move_id);
        }
        BattleEvent::MegaEvolve { actor, species, item } => {
            enc.write_u8(138);
            encode_actor(enc, actor);
            encode_species_id(enc, species);
            enc.write_opt(item, encode_item_id);
        }
        BattleEvent::MoveAttr { attr } => {
            enc.write_u8(139);
            encode_move_attr(enc, attr);
        }
        BattleEvent::Anim { user, move_id, target } => {
            enc.write_u8(140);
            encode_actor(enc, user);
            encode_move_id(enc, move_id);
            encode_actor(enc, target);
        }
        BattleEvent::Player { side } => {
            enc.write_u8(141);
            encode_side_id(enc, side);
        }
        BattleEvent::Hint { hint } => {
            enc.write_u8(142);
            encode_hint(enc, hint);
        }
        BattleEvent::Message { message } => {
            enc.write_u8(143);
            encode_message(enc, message);
        }
        BattleEvent::Replace { actor, species, level, gender } => {
            enc.write_u8(144);
            encode_actor(enc, actor);
            encode_species_id(enc, species);
            enc.write_u8(level);
            encode_gender(enc, gender);
        }
        BattleEvent::Blank => enc.write_u8(145),
        BattleEvent::Timestamp => enc.write_u8(146),
        BattleEvent::TeamSize { side, size } => {
            enc.write_u8(147);
            encode_side_id(enc, side);
            enc.write_u8(size);
        }
        BattleEvent::Upkeep => enc.write_u8(148),
        BattleEvent::Win { side } => {
            enc.write_u8(149);
            encode_side_id(enc, side);
        }
        BattleEvent::Tie => enc.write_u8(150),
        BattleEvent::Rng { bound, result } => {
            enc.write_u8(151);
            enc.write_u32(bound);
            enc.write_u32(result);
        }
    }
}

fn decode_event(dec: &mut Decoder<'_>, dex: &Dex) -> Result<BattleEvent, CheckpointError> {
    match dec.read_u8()? {
        0 => Ok(BattleEvent::Poke {
            side: decode_side_id(dec)?,
            species: decode_species_id(dec, dex)?,
            level: dec.read_u8()?,
            gender: decode_gender(dec)?,
        }),
        1 => Ok(BattleEvent::TeamPreview { bring: dec.read_opt(Decoder::read_u8)? }),
        2 => Ok(BattleEvent::Start),
        3 => Ok(BattleEvent::Turn { turn: dec.read_u16()? }),
        4 => Ok(BattleEvent::Switch {
            actor: decode_actor(dec, dex)?,
            team_index: dec.read_u8()?,
            level: dec.read_u8()?,
            hp: dec.read_u16()?,
            max_hp: dec.read_u16()?,
            status: decode_status(dec)?,
            tera: dec.read_opt(decode_type)?,
            from: dec.read_opt(|dec| decode_move_id(dec, dex))?,
            shown: dec.read_opt(|dec| decode_species_id(dec, dex))?,
            gender: decode_gender(dec)?,
        }),
        5 => Ok(BattleEvent::Drag {
            actor: decode_actor(dec, dex)?,
            team_index: dec.read_u8()?,
            level: dec.read_u8()?,
            hp: dec.read_u16()?,
            max_hp: dec.read_u16()?,
            status: decode_status(dec)?,
            tera: dec.read_opt(decode_type)?,
            shown: dec.read_opt(|dec| decode_species_id(dec, dex))?,
            gender: decode_gender(dec)?,
        }),
        6 => Ok(BattleEvent::Move {
            user: decode_actor(dec, dex)?,
            move_id: decode_move_id(dec, dex)?,
            target: dec.read_opt(|dec| decode_actor(dec, dex))?,
            from: dec.read_opt(|dec| decode_move_from(dec, dex))?,
        }),
        7 => Ok(BattleEvent::Damage {
            target: decode_actor(dec, dex)?,
            hp: dec.read_u16()?,
            max_hp: dec.read_u16()?,
            status: decode_status(dec)?,
            source: decode_damage_source(dec, dex)?,
        }),
        8 => Ok(BattleEvent::Heal {
            target: decode_actor(dec, dex)?,
            hp: dec.read_u16()?,
            max_hp: dec.read_u16()?,
            status: decode_status(dec)?,
            source: decode_heal_source(dec, dex)?,
        }),
        9 => Ok(BattleEvent::Crit { target: decode_actor(dec, dex)? }),
        10 => Ok(BattleEvent::SuperEffective { target: decode_actor(dec, dex)?, level: dec.read_u8()? }),
        11 => Ok(BattleEvent::Resisted { target: decode_actor(dec, dex)?, level: dec.read_u8()? }),
        12 => Ok(BattleEvent::Immune { target: decode_actor(dec, dex)? }),
        13 => Ok(BattleEvent::OhkoImmune { target: decode_actor(dec, dex)? }),
        14 => Ok(BattleEvent::HitCount { target: decode_actor(dec, dex)?, hits: dec.read_u8()? }),
        15 => Ok(BattleEvent::Ohko),
        16 => Ok(BattleEvent::Miss { user: decode_actor(dec, dex)?, target: decode_actor(dec, dex)? }),
        17 => Ok(BattleEvent::Boost {
            target: decode_actor(dec, dex)?,
            stat: decode_boost_id(dec)?,
            amount: dec.read_u8()?,
        }),
        18 => Ok(BattleEvent::Unboost {
            target: decode_actor(dec, dex)?,
            stat: decode_boost_id(dec)?,
            amount: dec.read_u8()?,
        }),
        19 => Ok(BattleEvent::Fail { user: decode_actor(dec, dex)? }),
        20 => Ok(BattleEvent::HealFail { target: decode_actor(dec, dex)? }),
        21 => Ok(BattleEvent::NoTarget { user: decode_actor(dec, dex)? }),
        22 => Ok(BattleEvent::StruggleStart { actor: decode_actor(dec, dex)? }),
        23 => Ok(BattleEvent::ProtectStart { actor: decode_actor(dec, dex)?, move_id: decode_move_id(dec, dex)? }),
        24 => Ok(BattleEvent::Protected { target: decode_actor(dec, dex)? }),
        25 => Ok(BattleEvent::ProtectionBroken { target: decode_actor(dec, dex)?, move_id: decode_move_id(dec, dex)? }),
        26 => Ok(BattleEvent::Terastallize { actor: decode_actor(dec, dex)?, ty: decode_type(dec)? }),
        27 => Ok(BattleEvent::StatusStart {
            target: decode_actor(dec, dex)?,
            status: decode_status(dec)?,
            from_move: dec.read_opt(|dec| decode_move_id(dec, dex))?,
        }),
        28 => Ok(BattleEvent::CureStatus {
            target: decode_actor(dec, dex)?,
            status: decode_status(dec)?,
            from_move: dec.read_opt(|dec| decode_move_id(dec, dex))?,
        }),
        29 => Ok(BattleEvent::StatusCant { actor: decode_actor(dec, dex)?, status: decode_status(dec)? }),
        30 => Ok(BattleEvent::StatusFail { target: decode_actor(dec, dex)?, status: decode_status(dec)? }),
        31 => Ok(BattleEvent::Cant { actor: decode_actor(dec, dex)?, reason: decode_cant_reason(dec, dex)? }),
        32 => Ok(BattleEvent::VolatileStart {
            actor: decode_actor(dec, dex)?,
            volatile: decode_volatile(dec)?,
            move_id: dec.read_opt(|dec| decode_move_id(dec, dex))?,
        }),
        33 => Ok(BattleEvent::VolatileEnd { actor: decode_actor(dec, dex)?, volatile: decode_volatile(dec)? }),
        34 => Ok(BattleEvent::VolatileActivate { actor: decode_actor(dec, dex)?, volatile: decode_volatile(dec)? }),
        35 => Ok(BattleEvent::MustRecharge { actor: decode_actor(dec, dex)? }),
        36 => Ok(BattleEvent::Faint { actor: decode_actor(dec, dex)? }),
        37 => Ok(BattleEvent::Weather { weather: dec.read_opt(decode_weather)?, upkeep: dec.read_bool()? }),
        38 => Ok(BattleEvent::FieldStart {
            effect: decode_field_effect(dec)?,
            of: dec.read_opt(|dec| decode_actor(dec, dex))?,
        }),
        39 => Ok(BattleEvent::FieldEnd { effect: decode_field_effect(dec)? }),
        40 => Ok(BattleEvent::SideStart { side: decode_side_id(dec)?, condition: decode_side_condition(dec)? }),
        41 => Ok(BattleEvent::SideEnd { side: decode_side_id(dec)?, condition: decode_side_condition(dec)? }),
        42 => Ok(BattleEvent::TerrainActivate { target: decode_actor(dec, dex)?, terrain: decode_terrain(dec)? }),
        43 => Ok(BattleEvent::MoveFail {
            user: decode_actor(dec, dex)?,
            move_id: decode_move_id(dec, dex)?,
            note: decode_fail_note(dec)?,
        }),
        44 => Ok(BattleEvent::Prepare { user: decode_actor(dec, dex)?, move_id: decode_move_id(dec, dex)? }),
        45 => Ok(BattleEvent::ChargeStart { actor: decode_actor(dec, dex)?, move_id: decode_move_id(dec, dex)? }),
        46 => Ok(BattleEvent::LostFocus { actor: decode_actor(dec, dex)? }),
        47 => Ok(BattleEvent::FatigueConfusion { actor: decode_actor(dec, dex)? }),
        48 => Ok(BattleEvent::UproarStart { actor: decode_actor(dec, dex)?, upkeep: dec.read_bool()? }),
        49 => Ok(BattleEvent::UproarEnd { actor: decode_actor(dec, dex)? }),
        50 => Ok(BattleEvent::UproarPreventsSleep { target: decode_actor(dec, dex)?, own: dec.read_bool()? }),
        51 => Ok(BattleEvent::FutureMoveStart { user: decode_actor(dec, dex)?, move_id: decode_move_id(dec, dex)? }),
        52 => Ok(BattleEvent::FutureMoveEnd { target: decode_actor(dec, dex)?, move_id: decode_move_id(dec, dex)? }),
        53 => Ok(BattleEvent::EffectStart {
            actor: decode_actor(dec, dex)?,
            effect: decode_volatile_effect(dec, dex)?,
            of: dec.read_opt(|dec| decode_actor(dec, dex))?,
            from: dec.read_opt(|dec| decode_move_id(dec, dex))?,
        }),
        54 => Ok(BattleEvent::EffectEnd {
            actor: decode_actor(dec, dex)?,
            effect: decode_volatile_effect(dec, dex)?,
            silent: dec.read_bool()?,
        }),
        55 => Ok(BattleEvent::EffectEndFrom {
            actor: decode_actor(dec, dex)?,
            effect: decode_volatile_effect(dec, dex)?,
            move_id: decode_move_id(dec, dex)?,
            of: decode_actor(dec, dex)?,
        }),
        56 => Ok(BattleEvent::EffectActivate {
            actor: decode_actor(dec, dex)?,
            effect: decode_volatile_effect(dec, dex)?,
            of: dec.read_opt(|dec| decode_actor(dec, dex))?,
        }),
        57 => Ok(BattleEvent::EffectCant {
            actor: decode_actor(dec, dex)?,
            effect: decode_volatile_effect(dec, dex)?,
            move_id: dec.read_opt(|dec| decode_move_id(dec, dex))?,
        }),
        58 => Ok(BattleEvent::EffectDamage {
            target: decode_actor(dec, dex)?,
            hp: dec.read_u16()?,
            max_hp: dec.read_u16()?,
            status: decode_status(dec)?,
            effect: decode_volatile_effect(dec, dex)?,
            of: dec.read_opt(|dec| decode_actor(dec, dex))?,
        }),
        59 => Ok(BattleEvent::EffectHeal {
            target: decode_actor(dec, dex)?,
            hp: dec.read_u16()?,
            max_hp: dec.read_u16()?,
            status: decode_status(dec)?,
            effect: decode_volatile_effect(dec, dex)?,
        }),
        60 => Ok(BattleEvent::PerishCount {
            actor: decode_actor(dec, dex)?,
            count: dec.read_u8()?,
            silent: dec.read_bool()?,
        }),
        61 => Ok(BattleEvent::FieldActivate { effect: decode_volatile_effect(dec, dex)? }),
        62 => Ok(BattleEvent::GuardStart { actor: decode_actor(dec, dex)?, condition: decode_side_condition(dec)? }),
        63 => Ok(BattleEvent::HazardEnd {
            side: decode_side_id(dec)?,
            condition: decode_side_condition(dec)?,
            from: dec.read_opt(|dec| decode_move_id(dec, dex))?,
            of: dec.read_opt(|dec| decode_actor(dec, dex))?,
        }),
        64 => Ok(BattleEvent::ToxicSpikesAbsorbed { side: decode_side_id(dec)?, of: decode_actor(dec, dex)? }),
        65 => Ok(BattleEvent::ConditionDamage {
            target: decode_actor(dec, dex)?,
            hp: dec.read_u16()?,
            max_hp: dec.read_u16()?,
            status: decode_status(dec)?,
            condition: decode_side_condition(dec)?,
        }),
        66 => Ok(BattleEvent::MoveHeal {
            target: decode_actor(dec, dex)?,
            hp: dec.read_u16()?,
            max_hp: dec.read_u16()?,
            status: decode_status(dec)?,
            move_id: decode_move_id(dec, dex)?,
        }),
        67 => {
            let target = decode_actor(dec, dex)?;
            let hp = dec.read_u16()?;
            let max_hp = dec.read_u16()?;
            let status = decode_status(dec)?;
            let wisher = decode_species_id(dec, dex)?;
            let wisher_id = dec.read_u8()?;
            if (wisher_id as usize) >= MAX_TEAM {
                return Err(CheckpointError::InvalidData("WishHeal wisher_id out of range"));
            }
            Ok(BattleEvent::WishHeal { target, hp, max_hp, status, wisher, wisher_id })
        }
        68 => Ok(BattleEvent::ClearAllBoost),
        69 => Ok(BattleEvent::SwapSideConditions),
        70 => Ok(BattleEvent::GravityCant { actor: decode_actor(dec, dex)?, move_id: decode_move_id(dec, dex)? }),
        71 => Ok(BattleEvent::MagicRoomEnd { of: decode_actor(dec, dex)? }),
        72 => Ok(BattleEvent::PledgeWaiting { user: decode_actor(dec, dex)?, ally: decode_actor(dec, dex)? }),
        73 => Ok(BattleEvent::PledgeCombine),
        74 => Ok(BattleEvent::SetBoost {
            target: decode_actor(dec, dex)?,
            stat: decode_boost_id(dec)?,
            stage: dec.read_i8()?,
            move_id: decode_move_id(dec, dex)?,
        }),
        75 => Ok(BattleEvent::SetHp {
            target: decode_actor(dec, dex)?,
            hp: dec.read_u16()?,
            max_hp: dec.read_u16()?,
            status: decode_status(dec)?,
            silent: dec.read_bool()?,
        }),
        76 => Ok(BattleEvent::CopyBoost { source: decode_actor(dec, dex)?, target: decode_actor(dec, dex)? }),
        77 => Ok(BattleEvent::SwapBoost {
            source: decode_actor(dec, dex)?,
            target: decode_actor(dec, dex)?,
            move_id: decode_move_id(dec, dex)?,
        }),
        78 => Ok(BattleEvent::InvertBoost { target: decode_actor(dec, dex)? }),
        79 => Ok(BattleEvent::ClearBoost { target: decode_actor(dec, dex)? }),
        80 => Ok(BattleEvent::MoveActivate {
            actor: decode_actor(dec, dex)?,
            move_id: decode_move_id(dec, dex)?,
            of: dec.read_opt(|dec| decode_actor(dec, dex))?,
        }),
        81 => Ok(BattleEvent::PpDrain {
            target: decode_actor(dec, dex)?,
            move_id: decode_move_id(dec, dex)?,
            amount: dec.read_u8()?,
        }),
        82 => Ok(BattleEvent::TypeChange {
            target: decode_actor(dec, dex)?,
            types: decode_type_set(dec)?,
            silent: dec.read_bool()?,
        }),
        83 => Ok(BattleEvent::TypeCopy { target: decode_actor(dec, dex)?, of: decode_actor(dec, dex)? }),
        84 => Ok(BattleEvent::TypeAdd {
            target: decode_actor(dec, dex)?,
            ty: decode_type(dec)?,
            move_id: dec.read_opt(|dec| decode_move_id(dec, dex))?,
        }),
        85 => Ok(BattleEvent::ManipulationStart {
            actor: decode_actor(dec, dex)?,
            volatile: decode_manipulation_volatile(dec)?,
            silent: dec.read_bool()?,
        }),
        86 => Ok(BattleEvent::ManipulationEnd {
            actor: decode_actor(dec, dex)?,
            volatile: decode_manipulation_volatile(dec)?,
            silent: dec.read_bool()?,
        }),
        87 => Ok(BattleEvent::SingleTurn { actor: decode_actor(dec, dex)?, move_id: decode_move_id(dec, dex)? }),
        88 => Ok(BattleEvent::Nothing),
        89 => Ok(BattleEvent::ManipulationHeal {
            target: decode_actor(dec, dex)?,
            hp: dec.read_u16()?,
            max_hp: dec.read_u16()?,
            status: decode_status(dec)?,
            from: dec.read_opt(decode_manipulation_volatile)?,
        }),
        90 => Ok(BattleEvent::MoveNull {
            user: decode_actor(dec, dex)?,
            move_id: decode_move_id(dec, dex)?,
            from: dec.read_opt(|dec| decode_move_from(dec, dex))?,
        }),
        91 => Ok(BattleEvent::CantNoPp {
            actor: decode_actor(dec, dex)?,
            move_id: dec.read_opt(|dec| decode_move_id(dec, dex))?,
        }),
        92 => Ok(BattleEvent::Swap {
            actor: decode_actor(dec, dex)?,
            slot: dec.read_u8()?,
            move_id: decode_move_id(dec, dex)?,
        }),
        93 => Ok(BattleEvent::ActivateMove {
            target: decode_actor(dec, dex)?,
            move_id: decode_move_id(dec, dex)?,
            about: dec.read_opt(|dec| decode_move_id(dec, dex))?,
            amount: dec.read_u8()?,
        }),
        94 => Ok(BattleEvent::MoveSingleTurn {
            target: decode_actor(dec, dex)?,
            move_id: decode_move_id(dec, dex)?,
            of: dec.read_opt(|dec| decode_actor(dec, dex))?,
        }),
        95 => Ok(BattleEvent::Transform { actor: decode_actor(dec, dex)?, target: decode_actor(dec, dex)? }),
        96 => Ok(BattleEvent::MimicStart { actor: decode_actor(dec, dex)?, move_id: decode_move_id(dec, dex)? }),
        97 => Ok(BattleEvent::TypeChangeSilent { actor: decode_actor(dec, dex)?, types: decode_type_set(dec)? }),
        98 => Ok(BattleEvent::AbilityShow {
            actor: decode_actor(dec, dex)?,
            ability: decode_ability_id(dec, dex)?,
            note: decode_ability_note(dec, dex)?,
            cause: dec.read_opt(|dec| decode_cause(dec, dex))?,
        }),
        99 => Ok(BattleEvent::ItemShow {
            actor: decode_actor(dec, dex)?,
            item: decode_item_id(dec, dex)?,
            cause: dec.read_opt(|dec| decode_cause(dec, dex))?,
        }),
        100 => Ok(BattleEvent::ItemEnd {
            actor: decode_actor(dec, dex)?,
            item: decode_item_id(dec, dex)?,
            note: decode_item_end_note(dec, dex)?,
            from: dec.read_opt(|dec| decode_effect_name(dec, dex))?,
            of: dec.read_opt(|dec| decode_actor(dec, dex))?,
        }),
        101 => Ok(BattleEvent::FlingNoItem { actor: decode_actor(dec, dex)? }),
        102 => Ok(BattleEvent::BoostFrom {
            target: decode_actor(dec, dex)?,
            stat: decode_boost_id(dec)?,
            amount: dec.read_u8()?,
            unboost: dec.read_bool()?,
            cause: decode_cause(dec, dex)?,
        }),
        103 => Ok(BattleEvent::StatusFrom {
            target: decode_actor(dec, dex)?,
            status: decode_status(dec)?,
            cause: decode_cause(dec, dex)?,
        }),
        104 => Ok(BattleEvent::CureStatusFrom {
            target: decode_actor(dec, dex)?,
            status: decode_status(dec)?,
            cause: decode_cause(dec, dex)?,
            silent: dec.read_bool()?,
        }),
        105 => Ok(BattleEvent::ImmuneFrom {
            target: decode_actor(dec, dex)?,
            detail: dec.read_opt(|dec| decode_line_arg(dec, dex))?,
            cause: decode_cause(dec, dex)?,
        }),
        106 => Ok(BattleEvent::FailFrom {
            target: decode_actor(dec, dex)?,
            what: decode_line_arg(dec, dex)?,
            detail: dec.read_opt(|dec| decode_line_arg(dec, dex))?,
            cause: decode_cause(dec, dex)?,
        }),
        107 => Ok(BattleEvent::WeatherFrom { weather: decode_weather(dec)?, cause: decode_cause(dec, dex)? }),
        108 => Ok(BattleEvent::FieldStartFrom { effect: decode_field_effect(dec)?, cause: decode_cause(dec, dex)? }),
        109 => Ok(BattleEvent::ActivateEffect {
            actor: decode_actor(dec, dex)?,
            effect: decode_effect_name(dec, dex)?,
            args: [dec.read_opt(|dec| decode_line_arg(dec, dex))?, dec.read_opt(|dec| decode_line_arg(dec, dex))?],
            of: dec.read_opt(|dec| decode_actor(dec, dex))?,
        }),
        110 => Ok(BattleEvent::EffectStartEnd {
            actor: decode_actor(dec, dex)?,
            start: dec.read_bool()?,
            what: decode_line_arg(dec, dex)?,
            effect: dec.read_opt(|dec| decode_effect_name(dec, dex))?,
            cause: dec.read_opt(|dec| decode_cause(dec, dex))?,
            silent: dec.read_bool()?,
        }),
        111 => Ok(BattleEvent::Block {
            actor: decode_actor(dec, dex)?,
            effect: decode_effect_name(dec, dex)?,
            arg: dec.read_opt(|dec| decode_line_arg(dec, dex))?,
            of: dec.read_opt(|dec| decode_actor(dec, dex))?,
        }),
        112 => Ok(BattleEvent::CantFrom {
            actor: decode_actor(dec, dex)?,
            effect: decode_effect_name(dec, dex)?,
            move_id: dec.read_opt(|dec| decode_move_id(dec, dex))?,
            of: dec.read_opt(|dec| decode_actor(dec, dex))?,
        }),
        113 => Ok(BattleEvent::FormeChange {
            actor: decode_actor(dec, dex)?,
            species: decode_species_id(dec, dex)?,
            msg: dec.read_bool()?,
            cause: dec.read_opt(|dec| decode_cause(dec, dex))?,
        }),
        114 => Ok(BattleEvent::DetailsChange {
            actor: decode_actor(dec, dex)?,
            species: decode_species_id(dec, dex)?,
            level: dec.read_u8()?,
            tera: dec.read_opt(decode_type)?,
            silent: dec.read_bool()?,
            gender: decode_gender(dec)?,
        }),
        115 => Ok(BattleEvent::HealSilent {
            target: decode_actor(dec, dex)?,
            hp: dec.read_u16()?,
            max_hp: dec.read_u16()?,
            status: decode_status(dec)?,
        }),
        116 => Ok(BattleEvent::WeatherActivate { weather: decode_weather(dec)? }),
        117 => Ok(BattleEvent::ClearNegativeBoost { target: decode_actor(dec, dex)?, silent: dec.read_bool()? }),
        118 => Ok(BattleEvent::ClearPositiveBoost {
            target: decode_actor(dec, dex)?,
            source: decode_actor(dec, dex)?,
            move_id: decode_move_id(dec, dex)?,
        }),
        119 => Ok(BattleEvent::ClearBoostFrom { target: decode_actor(dec, dex)?, cause: decode_cause(dec, dex)? }),
        120 => Ok(BattleEvent::CopyBoostFrom {
            source: decode_actor(dec, dex)?,
            target: decode_actor(dec, dex)?,
            cause: decode_cause(dec, dex)?,
        }),
        121 => Ok(BattleEvent::TypeChangeFrom {
            target: decode_actor(dec, dex)?,
            types: decode_type_set(dec)?,
            cause: decode_cause(dec, dex)?,
        }),
        122 => Ok(BattleEvent::TransformFrom {
            actor: decode_actor(dec, dex)?,
            target: decode_actor(dec, dex)?,
            cause: decode_cause(dec, dex)?,
        }),
        123 => Ok(BattleEvent::WeatherFail {
            source: decode_actor(dec, dex)?,
            effect: decode_effect_name(dec, dex)?,
            weather: decode_weather(dec)?,
        }),
        124 => Ok(BattleEvent::WeatherMoveFail {
            user: decode_actor(dec, dex)?,
            move_id: decode_move_id(dec, dex)?,
            weather: decode_weather(dec)?,
        }),
        125 => Ok(BattleEvent::FormeChangeSilent {
            actor: decode_actor(dec, dex)?,
            species: decode_species_id(dec, dex)?,
            cause: decode_cause(dec, dex)?,
        }),
        126 => {
            Ok(BattleEvent::ActivateSource { actor: decode_actor(dec, dex)?, ability: decode_ability_id(dec, dex)? })
        }
        127 => {
            Ok(BattleEvent::AbilityNamed { actor: decode_actor(dec, dex)?, name: intern_event_text(dec.read_str()?)? })
        }
        128 => Ok(BattleEvent::HealFromSilent {
            target: decode_actor(dec, dex)?,
            hp: dec.read_u16()?,
            max_hp: dec.read_u16()?,
            status: decode_status(dec)?,
            cause: decode_cause(dec, dex)?,
        }),
        129 => Ok(BattleEvent::ZBroken { target: decode_actor(dec, dex)? }),
        130 => Ok(BattleEvent::StartFrom {
            actor: decode_actor(dec, dex)?,
            what: intern_event_text(dec.read_str()?)?,
            arg: dec.read_opt(|dec| decode_line_arg(dec, dex))?,
            cause: decode_cause(dec, dex)?,
        }),
        131 => Ok(BattleEvent::SetBoostFrom {
            target: decode_actor(dec, dex)?,
            stat: decode_boost_id(dec)?,
            stage: dec.read_i8()?,
            cause: decode_cause(dec, dex)?,
        }),
        132 => Ok(BattleEvent::SkillSwapActivate {
            source: decode_actor(dec, dex)?,
            abilities: dec.read_opt(|dec| Ok((decode_ability_id(dec, dex)?, decode_ability_id(dec, dex)?)))?,
            of: decode_actor(dec, dex)?,
        }),
        133 => Ok(BattleEvent::FailBy { target: decode_actor(dec, dex)?, cause: decode_cause(dec, dex)? }),
        134 => Ok(BattleEvent::AbilityReplaced {
            holder: decode_actor(dec, dex)?,
            ability: decode_ability_id(dec, dex)?,
            target: decode_actor(dec, dex)?,
            old: decode_ability_id(dec, dex)?,
        }),
        135 => Ok(BattleEvent::AbilityEnd { actor: decode_actor(dec, dex)? }),
        136 => Ok(BattleEvent::SkillSwap {
            source: decode_actor(dec, dex)?,
            target: decode_actor(dec, dex)?,
            abilities: dec.read_opt(|dec| Ok((decode_ability_id(dec, dex)?, decode_ability_id(dec, dex)?)))?,
        }),
        137 => Ok(BattleEvent::MoveFieldActivate { move_id: decode_move_id(dec, dex)? }),
        138 => Ok(BattleEvent::MegaEvolve {
            actor: decode_actor(dec, dex)?,
            species: decode_species_id(dec, dex)?,
            item: dec.read_opt(|dec| decode_item_id(dec, dex))?,
        }),
        139 => Ok(BattleEvent::MoveAttr { attr: decode_move_attr(dec)? }),
        140 => Ok(BattleEvent::Anim {
            user: decode_actor(dec, dex)?,
            move_id: decode_move_id(dec, dex)?,
            target: decode_actor(dec, dex)?,
        }),
        141 => Ok(BattleEvent::Player { side: decode_side_id(dec)? }),
        142 => Ok(BattleEvent::Hint { hint: decode_hint(dec, dex)? }),
        143 => Ok(BattleEvent::Message { message: decode_message(dec)? }),
        144 => Ok(BattleEvent::Replace {
            actor: decode_actor(dec, dex)?,
            species: decode_species_id(dec, dex)?,
            level: dec.read_u8()?,
            gender: decode_gender(dec)?,
        }),
        145 => Ok(BattleEvent::Blank),
        146 => Ok(BattleEvent::Timestamp),
        147 => Ok(BattleEvent::TeamSize { side: decode_side_id(dec)?, size: dec.read_u8()? }),
        148 => Ok(BattleEvent::Upkeep),
        149 => Ok(BattleEvent::Win { side: decode_side_id(dec)? }),
        150 => Ok(BattleEvent::Tie),
        151 => Ok(BattleEvent::Rng { bound: dec.read_u32()?, result: dec.read_u32()? }),
        _ => Err(CheckpointError::InvalidData("invalid BattleEvent tag")),
    }
}

pub(crate) fn encode_event_log(enc: &mut Encoder, log: &EventLog) {
    let (enabled, sent, events) = log.checkpoint_parts();
    enc.write_bool(enabled);
    enc.write_u32(sent);
    enc.write_var_u32(events.len() as u32);
    for ev in events {
        encode_event(enc, ev);
    }
}

pub(crate) fn decode_event_log(dec: &mut Decoder<'_>, dex: &Dex) -> Result<EventLog, CheckpointError> {
    let enabled = dec.read_bool()?;
    let sent = dec.read_u32()?;
    let len = dec.read_len(MAX_EVENTS)?;
    // Each event takes at least 1 byte (its tag).
    if len > dec.remaining() {
        return Err(CheckpointError::Truncated);
    }
    if (sent as usize) > len {
        return Err(CheckpointError::InvalidData("EventLog sent exceeds event count"));
    }
    let mut events = Vec::with_capacity(len);
    for _ in 0..len {
        events.push(decode_event(dec, dex)?);
    }
    Ok(EventLog::from_checkpoint_parts(enabled, sent, events))
}
