//! Read-only damage-roll and opening-turn action-order queries for a described board.
//!
//! Rebuilds a scratch [`Battle`] from a complete board description (such as the
//! raw `arrays()` columns plus any extra facts those columns do not carry),
//! recomputes the battle's event filters, and runs the engine's own move
//! pipeline (`resolve::moves::run_move`) or action-queue resolution
//! (`resolve::queue::resolve_action`) without advancing a live battle.

use pikapro_data::gen9::{abilities as a, moves as ids, species as s};
use pikapro_data::{AbilityId, ItemId, MoveCategory, MoveId, SpeciesId, Stats, Type, TypeSet};

use crate::battle::Battle;
use crate::event::{BattleEvent, CantReason, EffectName, EventLog};
use crate::format::{Format, Gimmick, Gimmicks};
use crate::legal::LegalActions;
use crate::outcome::{OutcomeKind, OutcomeName, OutcomeValue};
use crate::request::Request;
use crate::resolve;
use crate::resolve::queue::{Action, ActionKind, MonRef};
use crate::rng::{BattleRng, Seed};
use crate::state::{
    BattleState, Boosts, FieldState, MAX_ACTIVE, MAX_MOVES, MAX_TEAM, MoveResult, MoveSlot, PokemonState, Position,
    PseudoWeather, SideCondition, SideId, SideState, Status, Terrain, Volatiles, Weather,
};
use crate::team::Gender;
use crate::util::StackVec;

/// Width of one Pokémon row in the `arrays()` layout.
pub const POKEMON_ROW_WIDTH: usize = 52;
/// Width of one side row in the `arrays()` layout.
pub const SIDE_ROW_WIDTH: usize = 21;
/// Width of the field row in the `arrays()` layout.
pub const FIELD_ROW_WIDTH: usize = 12;

/// Outcome status of a [`query_hit`] or [`query_order`] call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QueryStatus {
    /// The query succeeded.
    Ok,
    /// The move had no effect on the target (type, ability, or Prankster immunity).
    NoEffect,
    /// The move was stopped before dealing damage (Psychic Terrain, Protect,
    /// Fake Out after turn 1, sleep/freeze, Sucker Punch target not attacking, etc.).
    Stopped,
    /// The move depends on the target's declared action (Sucker Punch,
    /// Thunderclap, Upper Hand, Payback), which was not provided.
    NeedsAction,
    /// The board is invalid, the move is unsupported, or a required fact was
    /// missing from `extra`.
    Unsupported,
}

impl QueryStatus {
    /// Wire name of this status.
    pub const fn as_str(self) -> &'static str {
        match self {
            QueryStatus::Ok => "ok",
            QueryStatus::NoEffect => "no_effect",
            QueryStatus::Stopped => "stopped",
            QueryStatus::NeedsAction => "needs_action",
            QueryStatus::Unsupported => "unsupported",
        }
    }
}

/// Extra facts for one Pokémon that the `arrays()` columns do not carry.
///
/// Every field is `Option`: `None` means the caller did not supply that fact.
/// When a query needs a fact that is `None`, it returns [`QueryStatus::Unsupported`]
/// naming that fact instead of guessing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PokemonExtra {
    /// Hits taken from opposing damaging moves (Rage Fist).
    pub times_attacked: Option<u8>,
    /// Supreme Overlord's snapshotted fallen ally count (`0..=5`).
    pub supreme_overlord: Option<u8>,
    /// Disguise / Ice Face busted state.
    pub disguise_busted: Option<bool>,
    /// Whether Protean / Libero has already changed this Pokémon's type since switching in.
    pub protean_used: Option<bool>,
    /// Move locked by a Choice item or Gorilla Tactics.
    pub choice_lock: Option<MoveId>,
    /// Original (pre-Tera / pre-Roost) types (`PokemonState::base_types`).
    pub original_types: Option<TypeSet>,
    /// Added type from Forest's Curse or Trick-or-Treat (`None` if not given,
    /// `Some(None)` if explicitly no added type).
    pub added_type: Option<Option<Type>>,
    /// Bitmask of move types whose Stellar Tera boost has already been used.
    pub stellar_boosted: Option<u32>,
    /// Substitute HP in half-points (2× whole HP; `substitute_hp * 2`).
    pub substitute_hp_halves: Option<u16>,
    /// Unburden volatile state (`Some(true)` = active, `Some(false)` = inactive).
    pub unburden: Option<bool>,
    /// Move actions taken since switching in (Fake Out, First Impression).
    pub active_move_actions: Option<u8>,
    /// Previous turn's move outcome (Stomping Tantrum, Temper Flare).
    pub move_last_turn: Option<MoveResult>,
    /// Protosynthesis / Quark Drive boosted stat (`0=Atk, 1=Def, 2=SpA, 3=SpD, 4=Spe`).
    pub paradox_stat: Option<u8>,
    /// Slow Start turns remaining (`0` = ended).
    pub slow_start: Option<u8>,
    /// Fury Cutter current multiplier (`1`, `2`, or `4`).
    pub fury_cutter: Option<u8>,
    /// Rollout / Ice Ball consecutive hit count.
    pub rollout_hits: Option<u8>,
    /// Metronome item's consecutive move.
    pub metronome_move: Option<Option<MoveId>>,
    /// Metronome item's consecutive use count.
    pub metronome_count: Option<u8>,
    /// Stockpile layers (`1..=3`, Spit Up).
    pub stockpile_layers: Option<u8>,
    /// Helping Hand stack count.
    pub helping_hand: Option<u8>,
    /// Bitmask of move slots used since switching in (Last Resort).
    pub used_moves: Option<u8>,
    /// Whether this Pokémon has eaten a berry this battle (Belch).
    pub ate_berry: Option<bool>,
    /// Whether this Pokémon took damage this turn (Assurance).
    pub hurt_this_turn: Option<bool>,
    /// Bitmask (`1 << (6 * side + id)`) of attackers that damaged this Pokémon this turn (Avalanche, Revenge).
    pub damaged_by: Option<u16>,
    /// Whether this Pokémon had a stat lowered this turn (Lash Out).
    pub stats_lowered_this_turn: Option<bool>,
    /// Counter's stored double physical damage and attacker slot.
    pub counter_damage: Option<u16>,
    /// Counter's stored attacker slot.
    pub counter_slot: Option<Option<Position>>,
    /// Mirror Coat's stored double special damage and attacker slot.
    pub mirror_coat_damage: Option<u16>,
    /// Mirror Coat's stored attacker slot.
    pub mirror_coat_slot: Option<Option<Position>>,
}

/// Extra facts for one side that `SIDE_COLUMNS` does not carry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SideExtra {
    /// Whether an ally fainted last turn (Retaliate).
    pub fainted_last_turn: Option<bool>,
}

/// Extra facts for the field that `FIELD_COLUMNS` does not carry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FieldExtra {
    /// Last successful move this turn (Fusion Bolt, Fusion Flare).
    pub last_successful_move: Option<Option<MoveId>>,
    /// Echoed Voice `(turns_left, multiplier)`.
    pub echoed_voice: Option<(u8, u8)>,
}

/// All extra facts for one board.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoardExtra {
    /// Per-Pokémon extra facts, indexed by `[side][team_pos]`.
    pub pokemon: [[PokemonExtra; MAX_TEAM]; 2],
    /// Per-side extra facts.
    pub sides: [SideExtra; 2],
    /// Field-level extra facts.
    pub field: FieldExtra,
}

/// A declared action at the start of a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeclaredActionKind {
    /// Declare a move.
    Move {
        /// The move being used.
        move_id: MoveId,
        /// Explicit target position, if any.
        target: Option<Position>,
        /// Optional gimmick (`Terastallize` or `MegaEvolve`; Mega Evolution is refused).
        gimmick: Option<Gimmick>,
    },
    /// Declare a switch to `team_index`.
    Switch {
        /// Target bench index in `0..team_len`.
        team_index: u8,
    },
    /// Pass (no action).
    Pass,
}

/// One active slot's declared action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeclaredAction {
    /// Acting active position.
    pub user: Position,
    /// What the Pokémon declared.
    pub kind: DeclaredActionKind,
}

/// Input specification for one damage-roll query.
#[derive(Clone, Debug)]
pub struct HitQuery {
    /// Acting Pokémon's position.
    pub user: Position,
    /// Move to evaluate.
    pub move_id: MoveId,
    /// Target Pokémon's position.
    pub target: Position,
    /// Whether to evaluate critical-hit rolls (`true`) or non-crit rolls (`false`).
    pub crit: bool,
    /// Optional declared actions of active Pokémon (needed for Sucker Punch,
    /// Thunderclap, Upper Hand, Payback).
    pub declared_actions: Vec<DeclaredAction>,
}

/// Result of one [`query_hit`] evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HitResult {
    /// Status of the query.
    pub status: QueryStatus,
    /// Machine-readable reason (`""` when [`QueryStatus::Ok`]).
    pub reason: &'static str,
    /// Raw damage for rolls 85..=100 (before capping at target HP).
    pub damage: [u32; 16],
    /// Target's HP before the hit.
    pub hp_before: u16,
    /// Whether the target faints on each roll 85..=100.
    pub ko: [bool; 16],
}

impl HitResult {
    fn failed(status: QueryStatus, reason: &'static str, hp_before: u16) -> HitResult {
        HitResult { status, reason, damage: [0; 16], hp_before, ko: [false; 16] }
    }
}

/// One resolved action entry returned by [`query_order`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderEntry {
    /// Index in the caller's `actions` slice that produced this entry.
    pub action_index: usize,
    /// Acting Pokémon's position.
    pub user: Position,
    /// Action kind (`"move"`, `"switch"`, `"terastallize"`,
    /// `"before_turn_move"`, `"priority_charge_move"`).
    pub kind: &'static str,
    /// Showdown's order class (lower runs first: 5, 103, 106, 107, 200).
    pub order: u16,
    /// Priority in tenths (`priority * 10 + fractional_priority`).
    pub priority_tenths: i16,
    /// Signed action speed (after Trick Room).
    pub speed: i32,
    /// Tie group index (`0, 1, ...`); actions with equal sort keys share a group.
    pub tie_group: u8,
    /// Chance effects that could change this action's priority (e.g. `"quickclaw"`, `"quickdraw"`).
    pub chance_effects: Vec<&'static str>,
}

/// Result of one [`query_order`] evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderResult {
    /// Status of the query.
    pub status: QueryStatus,
    /// Machine-readable reason (`""` when [`QueryStatus::Ok`]).
    pub reason: &'static str,
    /// Resolved actions sorted by `(order, -priority_tenths, -speed)` with
    /// ties kept in input order and grouped by `tie_group`.
    pub actions: Vec<OrderEntry>,
}

/// A validated scratch board ready for read-only [`query_hit`] and [`query_order`] calls.
#[derive(Clone, Debug)]
pub struct Board {
    battle: Battle,
    extra: BoardExtra,
}

impl Board {
    /// Builds a scratch board from raw `arrays()` slices (`2 * 6 * 52`, `2 * 21`, `12`)
    /// and [`BoardExtra`].
    pub fn from_arrays(
        format: Format,
        pokemon: &[i32],
        sides: &[i32],
        field: &[i32],
        extra: BoardExtra,
    ) -> Result<Board, &'static str> {
        if pokemon.len() != 2 * MAX_TEAM * POKEMON_ROW_WIDTH
            || sides.len() != 2 * SIDE_ROW_WIDTH
            || field.len() != FIELD_ROW_WIDTH
        {
            return Err("bad_board");
        }
        let mut state = BattleState::default();
        let active_per_side = format.active_per_side();

        // Field.
        let turn = u16::try_from(field[0]).map_err(|_| "bad_board")?;
        state.turn = turn;
        state.field = decode_field(field, &extra.field)?;

        // Sides and Pokémon.
        for side in SideId::BOTH {
            let s_row = &sides[side.index() * SIDE_ROW_WIDTH..][..SIDE_ROW_WIDTH];
            let team_len = usize::try_from(s_row[0]).map_err(|_| "bad_board")?;
            if team_len > MAX_TEAM {
                return Err("bad_board");
            }
            let mut side_state = SideState::default();
            for pos in 0..team_len {
                let p_row = &pokemon[(side.index() * MAX_TEAM + pos) * POKEMON_ROW_WIDTH..][..POKEMON_ROW_WIDTH];
                let mon = decode_pokemon(&format, p_row, &extra.pokemon[side.index()][pos], side, pos)?;
                side_state.team.push(mon);
            }
            for slot in 0..MAX_ACTIVE {
                let a = s_row[1 + slot];
                if a == -1 {
                    side_state.active[slot] = None;
                } else {
                    if slot >= active_per_side {
                        return Err("bad_board");
                    }
                    let idx = usize::try_from(a).map_err(|_| "bad_board")?;
                    if idx != slot || idx >= team_len || side_state.team[idx].is_fainted() {
                        return Err("bad_board");
                    }
                    side_state.active[slot] = Some(idx as u8);
                }
            }
            side_state.total_fainted = u8::try_from(s_row[3]).map_err(|_| "bad_board")?;
            side_state.gimmicks_used = Gimmicks(u8::try_from(s_row[4]).map_err(|_| "bad_board")?);
            for (i, cond) in SideCondition::ALL.into_iter().enumerate() {
                let val = u8::try_from(s_row[6 + i]).map_err(|_| "bad_board")?;
                if val > 0 {
                    *side_state.conditions.turns_mut(cond) = val;
                    side_state.conditions.order.push(cond);
                }
            }
            if let Some(fainted) = extra.sides[side.index()].fainted_last_turn {
                side_state.fainted_last_turn = fainted;
            }
            state.sides[side.index()] = side_state;
        }

        Board::from_state(format, state, extra)
    }

    /// Builds a scratch board directly from a [`BattleState`] and [`BoardExtra`].
    pub fn from_state(format: Format, mut state: BattleState, extra: BoardExtra) -> Result<Board, &'static str> {
        let active_per_side = format.active_per_side();
        let mut order_counter = 1u16;
        for side in SideId::BOTH {
            let s = &mut state.sides[side.index()];
            for slot in 0..MAX_ACTIVE {
                if let Some(idx) = s.active[slot] {
                    if slot >= active_per_side || idx as usize != slot || idx as usize >= s.team.len() {
                        return Err("bad_board");
                    }
                    let mon = &mut s.team[idx as usize];
                    if mon.is_fainted() {
                        return Err("bad_board");
                    }
                    if mon.volatile_counters.ability_order == 0 {
                        mon.volatile_counters.ability_order = order_counter;
                    }
                    if mon.item.is_some() && mon.volatile_counters.item_order == 0 {
                        mon.volatile_counters.item_order = order_counter;
                    }
                    order_counter += 1;
                }
            }
        }
        let mut battle = Battle {
            format,
            state,
            rng: BattleRng::new(Seed::fast(0)),
            seed: Seed::fast(0),
            requests: [Request::Move; 2],
            pending: [None; 2],
            log: EventLog::new(false),
            result: None,
            faint_queue: StackVec::new(),
            queue: resolve::Queue::default(),
            mid_turn: false,
            active_move: None,
            order: resolve::OrderState::default(),
            move_state: resolve::MoveState::default(),
            event_filter: 0,
            prefixed_filter: 0,
            masks_cache: resolve::events::Masks::NONE,
            masks_cached: resolve::events::Cached::No,
            conditions_version: 1,
            masks_memo: resolve::events::MasksMemo::EMPTY,
            handler_sorts: 0,
            handler_calls: 0,
            fresh_speeds: 0,
            legal: [LegalActions::default(); 2],
            outcomes: None,
        };
        // Recompute event filters so abilities and items are never skipped.
        (battle.event_filter, battle.prefixed_filter) = resolve::events::filters(&battle);
        resolve::update_speed(&mut battle);
        Ok(Board { battle, extra })
    }

    /// The scratch battle's state.
    pub fn state(&self) -> &BattleState {
        self.battle.state()
    }
}

fn decode_type(v: i32) -> Result<Type, &'static str> {
    if !(0..=19).contains(&v) {
        return Err("bad_board");
    }
    // SAFETY / exact mapping: match all Type discriminants explicitly.
    Ok(match v {
        0 => Type::Normal,
        1 => Type::Fire,
        2 => Type::Water,
        3 => Type::Electric,
        4 => Type::Grass,
        5 => Type::Ice,
        6 => Type::Fighting,
        7 => Type::Poison,
        8 => Type::Ground,
        9 => Type::Flying,
        10 => Type::Psychic,
        11 => Type::Bug,
        12 => Type::Rock,
        13 => Type::Ghost,
        14 => Type::Dragon,
        15 => Type::Dark,
        16 => Type::Steel,
        17 => Type::Fairy,
        18 => Type::Stellar,
        19 => Type::Unknown,
        _ => return Err("bad_board"),
    })
}

fn decode_field(row: &[i32], extra: &FieldExtra) -> Result<FieldState, &'static str> {
    let mut f = FieldState {
        weather: match row[1] {
            -1 => None,
            0 => Some(Weather::Sun),
            1 => Some(Weather::Rain),
            2 => Some(Weather::Sand),
            3 => Some(Weather::Snow),
            4 => Some(Weather::HarshSun),
            5 => Some(Weather::HeavyRain),
            6 => Some(Weather::StrongWinds),
            _ => return Err("bad_board"),
        },
        weather_turns: u8::try_from(row[2]).map_err(|_| "bad_board")?,
        terrain: match row[3] {
            -1 => None,
            0 => Some(Terrain::Electric),
            1 => Some(Terrain::Grassy),
            2 => Some(Terrain::Misty),
            3 => Some(Terrain::Psychic),
            _ => return Err("bad_board"),
        },
        terrain_turns: u8::try_from(row[4]).map_err(|_| "bad_board")?,
        trick_room_turns: u8::try_from(row[5]).map_err(|_| "bad_board")?,
        gravity_turns: u8::try_from(row[6]).map_err(|_| "bad_board")?,
        magic_room_turns: u8::try_from(row[7]).map_err(|_| "bad_board")?,
        wonder_room_turns: u8::try_from(row[8]).map_err(|_| "bad_board")?,
        fairy_lock_turns: u8::try_from(row[9]).map_err(|_| "bad_board")?,
        ..FieldState::default()
    };
    if f.trick_room_turns > 0 {
        f.pseudo_order.push(PseudoWeather::TrickRoom);
    }
    if f.gravity_turns > 0 {
        f.pseudo_order.push(PseudoWeather::Gravity);
    }
    if f.magic_room_turns > 0 {
        f.pseudo_order.push(PseudoWeather::MagicRoom);
    }
    if f.wonder_room_turns > 0 {
        f.pseudo_order.push(PseudoWeather::WonderRoom);
    }
    if f.fairy_lock_turns > 0 {
        f.pseudo_order.push(PseudoWeather::FairyLock);
    }
    if let Some((turns, mult)) = extra.echoed_voice {
        f.echoed_voice_turns = turns;
        f.echoed_voice_multiplier = mult;
        if turns > 0 {
            f.pseudo_order.push(PseudoWeather::EchoedVoice);
        }
    }
    if let Some(m) = extra.last_successful_move {
        f.last_successful_move = m;
    }
    Ok(f)
}

fn decode_pokemon(
    format: &Format,
    row: &[i32],
    extra: &PokemonExtra,
    _side: SideId,
    pos: usize,
) -> Result<PokemonState, &'static str> {
    let dex = format.dex;
    let id = u8::try_from(row[0]).unwrap_or(pos as u8);
    let species_idx = usize::try_from(row[1]).map_err(|_| "bad_board")?;
    if species_idx >= dex.species.len() {
        return Err("bad_board");
    }
    let mut species = SpeciesId(species_idx as u16);
    let base_species = if row[2] == -1 {
        species
    } else {
        let idx = usize::try_from(row[2]).map_err(|_| "bad_board")?;
        if idx >= dex.species.len() {
            return Err("bad_board");
        }
        SpeciesId(idx as u16)
    };
    let level = u8::try_from(row[3]).map_err(|_| "bad_board")?;
    if !(1..=100).contains(&level) {
        return Err("bad_board");
    }
    let hp = u16::try_from(row[4]).map_err(|_| "bad_board")?;
    let max_hp = u16::try_from(row[5]).map_err(|_| "bad_board")?;
    if max_hp == 0 || hp > max_hp {
        return Err("bad_board");
    }
    let status_counter = u8::try_from(row[7]).map_err(|_| "bad_board")?;
    let status = match row[6] {
        0 => Status::None,
        1 => Status::Burn,
        2 => Status::Freeze { turns: status_counter },
        3 => Status::Paralysis,
        4 => Status::Poison,
        5 => Status::Toxic { counter: status_counter },
        6 => Status::Sleep { turns: status_counter },
        _ => return Err("bad_board"),
    };
    let type1 = decode_type(row[8])?;
    let type2 = if row[9] == -1 { None } else { Some(decode_type(row[9])?) };
    let types = TypeSet { primary: type1, secondary: type2 };
    let tera_type = if row[10] == -1 { Type::Normal } else { decode_type(row[10])? };
    let terastallized = row[11] != 0;
    let ability_idx = usize::try_from(row[12]).map_err(|_| "bad_board")?;
    if ability_idx >= dex.abilities.len() {
        return Err("bad_board");
    }
    let ability = AbilityId(ability_idx as u16);
    let item = if row[13] == -1 {
        None
    } else {
        let idx = usize::try_from(row[13]).map_err(|_| "bad_board")?;
        if idx >= dex.items.len() {
            return Err("bad_board");
        }
        Some(ItemId(idx as u16))
    };
    let atk = u16::try_from(row[14]).map_err(|_| "bad_board")?;
    let def = u16::try_from(row[15]).map_err(|_| "bad_board")?;
    let spa = u16::try_from(row[16]).map_err(|_| "bad_board")?;
    let spd = u16::try_from(row[17]).map_err(|_| "bad_board")?;
    let spe = u16::try_from(row[18]).map_err(|_| "bad_board")?;
    let stats = Stats::new(max_hp, atk, def, spa, spd, spe);

    let boost = |v: i32| -> Result<i8, &'static str> {
        if !(-6..=6).contains(&v) {
            return Err("bad_board");
        }
        Ok(v as i8)
    };
    let boosts = Boosts {
        atk: boost(row[19])?,
        def: boost(row[20])?,
        spa: boost(row[21])?,
        spd: boost(row[22])?,
        spe: boost(row[23])?,
        accuracy: boost(row[24])?,
        evasion: boost(row[25])?,
    };

    let mut moves = StackVec::<MoveSlot, MAX_MOVES>::new();
    for i in 0..MAX_MOVES {
        let base = 26 + i * 4;
        let mid = row[base];
        if mid == -1 {
            continue;
        }
        let idx = usize::try_from(mid).map_err(|_| "bad_board")?;
        if idx >= dex.moves.len() {
            return Err("bad_board");
        }
        let pp = u8::try_from(row[base + 1]).map_err(|_| "bad_board")?;
        let max_pp = u8::try_from(row[base + 2]).map_err(|_| "bad_board")?;
        let disabled = row[base + 3] != 0;
        moves.push(MoveSlot { id: MoveId(idx as u16), pp, max_pp, disabled, target: None });
    }

    let gender = match row[44] {
        0 => Gender::Male,
        1 => Gender::Female,
        2 => Gender::Genderless,
        _ => return Err("bad_board"),
    };

    let mut vol_bits = 0u128;
    for k in 0..4 {
        vol_bits |= u128::from(row[45 + k] as u32) << (32 * k);
    }
    let mut volatiles = Volatiles::default();
    volatiles.set(vol_bits);

    let can_mega_evo = if row[49] == -1 {
        None
    } else {
        let idx = usize::try_from(row[49]).map_err(|_| "bad_board")?;
        if idx >= dex.species.len() {
            return Err("bad_board");
        }
        Some(SpeciesId(idx as u16))
    };
    let last_move = if row[50] == -1 {
        None
    } else {
        let idx = usize::try_from(row[50]).map_err(|_| "bad_board")?;
        if idx >= dex.moves.len() {
            return Err("bad_board");
        }
        Some(MoveId(idx as u16))
    };
    let active_turns = u16::try_from(row[51]).map_err(|_| "bad_board")?;

    // Apply Disguise / Ice Face busted forme if requested via extra.
    if extra.disguise_busted == Some(true) {
        if species == s::MIMIKYU {
            species = s::MIMIKYU_BUSTED;
        } else if species == s::MIMIKYU_TOTEM {
            species = s::MIMIKYU_BUSTED_TOTEM;
        } else if species == s::EISCUE {
            species = s::EISCUE_NOICE;
        }
    }

    let species_types = dex.species(species).types;
    let base_types = extra.original_types.unwrap_or(species_types);

    let mut mon = PokemonState {
        id,
        species,
        level,
        base_types,
        species_types,
        types,
        tera_type,
        terastallized,
        stellar_boosted: extra.stellar_boosted.unwrap_or(0),
        ability,
        item,
        stats,
        set_stats: stats,
        hp,
        status,
        boosts,
        moves,
        volatiles,
        active_turns,
        last_move,
        active_move_actions: extra.active_move_actions.unwrap_or(0),
        speed: spe as i32,
        base_species,
        base_ability: ability,
        set_species: base_species,
        set_ability: ability,
        can_mega_evo,
        gender,
        ..PokemonState::default()
    };

    // Preserve type changes on non-Terastallized mons (Soak, etc.).
    if !terastallized && types != base_types {
        mon.volatile_counters.types = Some(types);
    }
    mon.volatile_counters.settled = active_turns > 0;

    // Apply extra facts.
    if let Some(n) = extra.times_attacked {
        mon.record.times_attacked = n;
        mon.volatile_counters.times_attacked = n;
    }
    if let Some(n) = extra.supreme_overlord {
        mon.volatile_counters.ability_state.fallen = n;
    }
    if let Some(b) = extra.disguise_busted {
        mon.volatile_counters.ability_state.busted = b;
    }
    if let Some(used) = extra.protean_used {
        mon.volatile_counters.ability_state.type_changed = used;
    }
    if let Some(m) = extra.choice_lock {
        mon.volatile_counters.choice_lock = m;
        mon.volatile_counters.ability_state.choice_lock = Some(m);
    }
    if let Some(added) = extra.added_type {
        mon.volatile_counters.added_type = added;
    }
    if let Some(halves) = extra.substitute_hp_halves {
        mon.volatile_counters.substitute_hp_halves = halves;
        if halves > 0 {
            mon.volatiles.set(Volatiles::SUBSTITUTE);
        } else {
            mon.volatiles.clear(Volatiles::SUBSTITUTE);
        }
    }
    if let Some(unburden) = extra.unburden {
        if unburden {
            mon.volatiles.set(Volatiles::UNBURDEN);
        } else {
            mon.volatiles.clear(Volatiles::UNBURDEN);
        }
    }
    if let Some(res) = extra.move_last_turn {
        mon.volatile_counters.move_last_turn = res;
    }
    if let Some(stat) = extra.paradox_stat {
        mon.volatile_counters.paradox_stat = stat;
    }
    if let Some(turns) = extra.slow_start {
        mon.volatile_counters.ability_state.slow_start = turns;
    }
    if let Some(mult) = extra.fury_cutter {
        mon.volatile_counters.fury_cutter = mult;
    }
    if let Some(hits) = extra.rollout_hits {
        mon.volatile_counters.rollout_hits = hits;
    }
    if let Some(mv) = extra.metronome_move {
        mon.volatile_counters.metronome_move = mv;
    }
    if let Some(count) = extra.metronome_count {
        mon.volatile_counters.metronome_count = count;
    }
    if let Some(layers) = extra.stockpile_layers {
        mon.volatile_counters.stockpile_layers = layers;
    }
    if let Some(hh) = extra.helping_hand {
        mon.volatile_counters.helping_hand = hh;
    }
    if let Some(used) = extra.used_moves {
        mon.record.used_moves = used;
    }
    if let Some(ate) = extra.ate_berry {
        mon.ate_berry = ate;
    }
    if let Some(hurt) = extra.hurt_this_turn {
        mon.volatile_counters.hurt_this_turn = hurt;
    }
    if let Some(bits) = extra.damaged_by {
        mon.volatile_counters.damaged_by = bits;
    }
    if let Some(lowered) = extra.stats_lowered_this_turn {
        mon.volatile_counters.stats_lowered_this_turn = lowered;
    }
    if let Some(dmg) = extra.counter_damage {
        mon.volatile_counters.counter_damage = dmg;
    }
    if let Some(slot) = extra.counter_slot {
        mon.volatile_counters.counter_slot = slot;
    }
    if let Some(dmg) = extra.mirror_coat_damage {
        mon.volatile_counters.mirror_coat_damage = dmg;
    }
    if let Some(slot) = extra.mirror_coat_slot {
        mon.volatile_counters.mirror_coat_slot = slot;
    }

    Ok(mon)
}

/// Checks whether a Pokémon's speed-related extra facts are present.
fn check_speed_facts(battle: &Battle, extra: &BoardExtra, pos: Position) -> Result<(), &'static str> {
    let Some(mon) = battle.state.at(pos) else { return Ok(()) };
    let mon_extra = &extra.pokemon[pos.side.index()][pos.slot as usize];
    if mon.ability == a::UNBURDEN
        && mon.item.is_none()
        && !resolve::abilities::ignoring_ability(battle, pos)
        && !mon.volatiles.has(Volatiles::UNBURDEN)
        && mon_extra.unburden.is_none()
    {
        return Err("unburden");
    }
    if mon.volatiles.has(Volatiles::PROTOSYNTHESIS | Volatiles::QUARK_DRIVE) && mon_extra.paradox_stat.is_none() {
        return Err("paradox_stat");
    }
    if mon.ability == a::SLOW_START
        && !resolve::abilities::ignoring_ability(battle, pos)
        && mon_extra.slow_start.is_none()
    {
        return Err("slow_start");
    }
    Ok(())
}

/// Checks all required extra facts and move preconditions for [`query_hit`].
fn check_hit_facts(board: &Board, hit: &HitQuery) -> Result<(), (QueryStatus, &'static str)> {
    let battle = &board.battle;
    let dex = battle.format.dex;
    let Some(user) = battle.state.at(hit.user) else {
        return Err((QueryStatus::Unsupported, "invalid_user"));
    };
    let Some(target) = battle.state.at(hit.target) else {
        return Err((QueryStatus::Unsupported, "invalid_target"));
    };
    if hit.move_id.index() >= dex.moves.len() {
        return Err((QueryStatus::Unsupported, "invalid_move"));
    }
    let data = dex.move_(hit.move_id);

    // Declared Mega Evolution is out of scope.
    for a in &hit.declared_actions {
        if matches!(a.kind, DeclaredActionKind::Move { gimmick: Some(Gimmick::MegaEvolve), .. }) {
            return Err((QueryStatus::Unsupported, "mega_evolution"));
        }
    }

    // Status moves have no damage rolls.
    if data.category == MoveCategory::Status {
        return Err((QueryStatus::Unsupported, "status_move"));
    }
    // Variable multi-hit moves have no single deterministic 16-roll array.
    if let Some((min, max)) = data.multihit
        && min != max
    {
        return Err((QueryStatus::Unsupported, "variable_multihit"));
    }
    // Random-power or move-calling moves.
    if matches!(
        hit.move_id,
        ids::PRESENT
            | ids::METRONOME
            | ids::SLEEP_TALK
            | ids::ASSIST
            | ids::COPYCAT
            | ids::MIRROR_MOVE
            | ids::NATURE_POWER
            | ids::ME_FIRST
    ) {
        return Err((QueryStatus::Unsupported, "random_move"));
    }

    // Moves that require the target's declared action.
    if let Some(need) = match hit.move_id {
        ids::SUCKER_PUNCH => Some("sucker_punch"),
        ids::THUNDERCLAP => Some("thunderclap"),
        ids::UPPER_HAND => Some("upper_hand"),
        ids::PAYBACK => Some("payback"),
        _ => None,
    } && !hit.declared_actions.iter().any(|a| a.user == hit.target)
    {
        return Err((QueryStatus::NeedsAction, need));
    }

    let u_extra = &board.extra.pokemon[hit.user.side.index()][hit.user.slot as usize];
    let t_extra = &board.extra.pokemon[hit.target.side.index()][hit.target.slot as usize];
    let s_extra = &board.extra.sides[hit.user.side.index()];
    let f_extra = &board.extra.field;

    // User-side extra facts.
    if matches!(user.ability, a::PROTEAN | a::LIBERO)
        && !resolve::abilities::ignoring_ability(battle, hit.user)
        && u_extra.protean_used.is_none()
    {
        return Err((QueryStatus::Unsupported, "protean_used"));
    }
    if user.ability == a::SUPREME_OVERLORD
        && !resolve::abilities::ignoring_ability(battle, hit.user)
        && u_extra.supreme_overlord.is_none()
    {
        return Err((QueryStatus::Unsupported, "supreme_overlord"));
    }
    if user.volatiles.has(Volatiles::CHOICE_LOCK) && u_extra.choice_lock.is_none() {
        return Err((QueryStatus::Unsupported, "choice_lock"));
    }
    if user.ability == a::GORILLA_TACTICS
        && !resolve::abilities::ignoring_ability(battle, hit.user)
        && user.active_turns > 1
        && u_extra.choice_lock.is_none()
    {
        return Err((QueryStatus::Unsupported, "choice_lock"));
    }
    if user.terastallized {
        if user.tera_type == Type::Stellar {
            if u_extra.stellar_boosted.is_none() {
                return Err((QueryStatus::Unsupported, "stellar_boosted"));
            }
        } else if u_extra.original_types.is_none() {
            return Err((QueryStatus::Unsupported, "original_types"));
        }
    } else if user.volatiles.has(Volatiles::ROOST) && u_extra.original_types.is_none() {
        return Err((QueryStatus::Unsupported, "original_types"));
    }
    if user.volatiles.has(Volatiles::PROTOSYNTHESIS | Volatiles::QUARK_DRIVE) && u_extra.paradox_stat.is_none() {
        return Err((QueryStatus::Unsupported, "paradox_stat"));
    }
    if user.ability == a::SLOW_START
        && !resolve::abilities::ignoring_ability(battle, hit.user)
        && u_extra.slow_start.is_none()
    {
        return Err((QueryStatus::Unsupported, "slow_start"));
    }
    if user.volatiles.has(Volatiles::METRONOME) && u_extra.metronome_count.is_none() {
        return Err((QueryStatus::Unsupported, "metronome_item"));
    }
    if user.volatiles.has(Volatiles::HELPING_HAND) && u_extra.helping_hand.is_none() {
        return Err((QueryStatus::Unsupported, "helping_hand"));
    }

    // Target-side extra facts.
    if target.volatiles.has(Volatiles::SUBSTITUTE) && t_extra.substitute_hp_halves.is_none() {
        return Err((QueryStatus::Unsupported, "substitute_hp"));
    }
    if target.volatiles.has(Volatiles::PROTOSYNTHESIS | Volatiles::QUARK_DRIVE) && t_extra.paradox_stat.is_none() {
        return Err((QueryStatus::Unsupported, "paradox_stat"));
    }
    if !resolve::abilities::ignoring_ability(battle, hit.target) {
        let disguise_intact_species =
            target.ability == a::DISGUISE && matches!(target.species, s::MIMIKYU | s::MIMIKYU_TOTEM);
        let ice_face_intact_species =
            target.ability == a::ICE_FACE && target.species == s::EISCUE && data.category == MoveCategory::Physical;
        if (disguise_intact_species || ice_face_intact_species) && t_extra.disguise_busted.is_none() {
            return Err((QueryStatus::Unsupported, "disguise_state"));
        }
    }

    // Move-specific extra facts.
    match hit.move_id {
        ids::RAGE_FIST if u_extra.times_attacked.is_none() => {
            return Err((QueryStatus::Unsupported, "times_attacked"));
        }
        ids::FAKE_OUT | ids::FIRST_IMPRESSION if user.active_turns > 1 && u_extra.active_move_actions.is_none() => {
            return Err((QueryStatus::Unsupported, "active_move_actions"));
        }
        ids::STOMPING_TANTRUM | ids::TEMPER_FLARE if u_extra.move_last_turn.is_none() => {
            return Err((QueryStatus::Unsupported, "move_last_turn"));
        }
        ids::RETALIATE if s_extra.fainted_last_turn.is_none() => {
            return Err((QueryStatus::Unsupported, "fainted_last_turn"));
        }
        ids::FUSION_BOLT | ids::FUSION_FLARE if f_extra.last_successful_move.is_none() => {
            return Err((QueryStatus::Unsupported, "last_successful_move"));
        }
        ids::ECHOED_VOICE if f_extra.echoed_voice.is_none() => {
            return Err((QueryStatus::Unsupported, "echoed_voice"));
        }
        ids::FURY_CUTTER if user.volatiles.has(Volatiles::FURY_CUTTER) && u_extra.fury_cutter.is_none() => {
            return Err((QueryStatus::Unsupported, "fury_cutter"));
        }
        ids::ROLLOUT | ids::ICE_BALL if user.volatiles.has(Volatiles::ROLLOUT) && u_extra.rollout_hits.is_none() => {
            return Err((QueryStatus::Unsupported, "rollout_hits"));
        }
        ids::SPIT_UP if user.volatiles.has(Volatiles::STOCKPILE) && u_extra.stockpile_layers.is_none() => {
            return Err((QueryStatus::Unsupported, "stockpile_layers"));
        }
        ids::LAST_RESORT if u_extra.used_moves.is_none() => {
            return Err((QueryStatus::Unsupported, "used_moves"));
        }
        ids::BELCH if u_extra.ate_berry.is_none() => {
            return Err((QueryStatus::Unsupported, "ate_berry"));
        }
        ids::ASSURANCE if t_extra.hurt_this_turn.is_none() => {
            return Err((QueryStatus::Unsupported, "hurt_this_turn"));
        }
        ids::AVALANCHE | ids::REVENGE if u_extra.damaged_by.is_none() => {
            return Err((QueryStatus::Unsupported, "damaged_by"));
        }
        ids::LASH_OUT if u_extra.stats_lowered_this_turn.is_none() => {
            return Err((QueryStatus::Unsupported, "stats_lowered_this_turn"));
        }
        ids::COUNTER if u_extra.counter_damage.is_none() => {
            return Err((QueryStatus::Unsupported, "counter_damage"));
        }
        ids::MIRROR_COAT if u_extra.mirror_coat_damage.is_none() => {
            return Err((QueryStatus::Unsupported, "mirror_coat_damage"));
        }
        ids::METAL_BURST | ids::COMEUPPANCE => {
            return Err((QueryStatus::Unsupported, "damaged_by"));
        }
        ids::ELECTRO_BALL | ids::GYRO_BALL => {
            check_speed_facts(battle, &board.extra, hit.user).map_err(|r| (QueryStatus::Unsupported, r))?;
            check_speed_facts(battle, &board.extra, hit.target).map_err(|r| (QueryStatus::Unsupported, r))?;
        }
        _ => {}
    }

    Ok(())
}

/// Converts a [`DeclaredAction`] into an unresolved queue [`Action`].
fn to_queue_action(battle: &Battle, decl: &DeclaredAction) -> Result<Option<Action>, &'static str> {
    let Some(user_mon) = battle.state.at(decl.user) else {
        return Err("invalid_user");
    };
    let mon_ref = MonRef { side: decl.user.side, id: user_mon.id };
    match decl.kind {
        DeclaredActionKind::Pass => Ok(None),
        DeclaredActionKind::Switch { team_index } => {
            let side = battle.state.side(decl.user.side);
            let Some(target_mon) = side.team.get(team_index as usize) else {
                return Err("invalid_switch");
            };
            if target_mon.is_fainted() || side.is_active(team_index) {
                return Err("invalid_switch");
            }
            let target = MonRef { side: decl.user.side, id: target_mon.id };
            Ok(Some(Action::new(ActionKind::Switch { target }, Some(mon_ref))))
        }
        DeclaredActionKind::Move { move_id, target, gimmick } => {
            if gimmick == Some(Gimmick::MegaEvolve) {
                return Err("mega_evolution");
            }
            if move_id.index() >= battle.format.dex.moves.len() {
                return Err("invalid_move");
            }
            let slot = user_mon.moves.iter().position(|m| m.id == move_id).unwrap_or(0) as u8;
            let target_loc = match target {
                Some(t) => resolve::targeting::loc_of(decl.user, t),
                None => 0,
            };
            Ok(Some(Action::new(ActionKind::Move { slot, move_id, target_loc, gimmick }, Some(mon_ref))))
        }
    }
}

/// Evaluates all 16 damage rolls (`85..=100`) for one declared move on `board`.
pub fn query_hit(board: &Board, hit: &HitQuery) -> HitResult {
    let hp_before = board.battle.state.at(hit.target).map_or(0, |m| m.hp);
    if let Err((status, reason)) = check_hit_facts(board, hit) {
        return HitResult::failed(status, reason, hp_before);
    }

    // Build a base scratch copy with the move slot ensured and declared actions queued.
    let mut base = board.battle.clone();
    base.rng = BattleRng::new(Seed::fast(0));

    // Ensure the user can pay PP for a queried move not in its 4 slots (e.g. hypothetical queries).
    if hit.move_id != ids::STRUGGLE {
        let user_mon = base.state.at_mut(hit.user).expect("checked active");
        if !user_mon.moves.iter().any(|m| m.id == hit.move_id) {
            let slot = MoveSlot { id: hit.move_id, pp: 5, max_pp: 5, disabled: false, target: None };
            if user_mon.moves.len() < MAX_MOVES {
                user_mon.moves.push(slot);
            } else {
                user_mon.moves[0] = slot;
            }
        }
    }

    // Suppress random fractional-priority procs while resolving declared actions.
    let turn = base.turn();
    base.set_outcomes(vec![
        OutcomeName {
            kind: OutcomeKind::Effect,
            user: None,
            target: None,
            move_id: None,
            effect: Some("quickclaw".into()),
            hit: None,
            nth: None,
            turn,
            value: OutcomeValue::Happens(false),
        },
        OutcomeName {
            kind: OutcomeKind::Effect,
            user: None,
            target: None,
            move_id: None,
            effect: Some("quickdraw".into()),
            hit: None,
            nth: None,
            turn,
            value: OutcomeValue::Happens(false),
        },
    ]);

    // Queue any declared actions of other Pokémon (for Sucker Punch, Upper Hand, etc.).
    for decl in &hit.declared_actions {
        if decl.user == hit.user {
            continue;
        }
        let Ok(Some(act)) = to_queue_action(&base, decl) else {
            continue;
        };
        let resolved = resolve::queue::resolve_action(&mut base, act, false);
        for a in resolved.iter() {
            base.queue.push(*a);
        }
    }

    // Resolve the user's own move action to get its exact priority and original_target.
    let user_decl = DeclaredAction {
        user: hit.user,
        kind: DeclaredActionKind::Move { move_id: hit.move_id, target: Some(hit.target), gimmick: None },
    };
    let user_action = match to_queue_action(&base, &user_decl) {
        Ok(Some(act)) => {
            let resolved = resolve::queue::resolve_action(&mut base, act, false);
            *resolved.last().expect("move action resolves to itself")
        }
        _ => return HitResult::failed(QueryStatus::Unsupported, "invalid_move", hp_before),
    };
    let target_loc = match user_action.kind {
        ActionKind::Move { target_loc, .. } => target_loc,
        _ => resolve::targeting::loc_of(hit.user, hit.target),
    };
    let run_opts = resolve::RunMoveOptions::of(&user_action);

    // Run roll 85 first; if the move did not deal damage to target, classify once and return.
    let (did_hit, dmg0, ko0) = run_single_roll(&base, hit, target_loc, run_opts, 85, false);
    if !did_hit {
        let (status, reason) = classify_non_hit(&base, hit, target_loc, run_opts);
        return HitResult::failed(status, reason, hp_before);
    }

    let mut damage = [0u32; 16];
    let mut ko = [false; 16];
    damage[0] = dmg0;
    ko[0] = ko0;

    for i in 1..16usize {
        let roll = 85 + i as u8;
        let (_, d, k) = run_single_roll(&base, hit, target_loc, run_opts, roll, false);
        damage[i] = d;
        ko[i] = k;
    }

    HitResult { status: QueryStatus::Ok, reason: "", damage, hp_before, ko }
}

fn run_single_roll(
    base: &Battle,
    hit: &HitQuery,
    target_loc: i8,
    run_opts: resolve::RunMoveOptions,
    roll: u8,
    log: bool,
) -> (bool, u32, bool) {
    let mut copy = base.clone();
    copy.rng = BattleRng::new(Seed::fast(0));
    copy.log = EventLog::new(log);
    let turn = copy.turn();
    copy.set_outcomes(vec![
        OutcomeName {
            kind: OutcomeKind::Hit,
            user: Some(hit.user),
            target: None,
            move_id: None,
            effect: None,
            hit: None,
            nth: None,
            turn,
            value: OutcomeValue::Happens(true),
        },
        OutcomeName {
            kind: OutcomeKind::Crit,
            user: Some(hit.user),
            target: Some(hit.target),
            move_id: None,
            effect: None,
            hit: None,
            nth: None,
            turn,
            value: OutcomeValue::Happens(hit.crit),
        },
        OutcomeName {
            kind: OutcomeKind::Damage,
            user: Some(hit.user),
            target: Some(hit.target),
            move_id: None,
            effect: None,
            hit: None,
            nth: None,
            turn,
            value: OutcomeValue::Number(roll),
        },
        // Keep all probabilistic effects (par, confusion, focusband, ficklebeam,
        // secondaries) deterministic across seeds. 100% effects are unaffected.
        OutcomeName {
            kind: OutcomeKind::Effect,
            user: None,
            target: None,
            move_id: None,
            effect: None,
            hit: None,
            nth: None,
            turn,
            value: OutcomeValue::Happens(false),
        },
    ]);
    copy.set_query_damage_capture(hit.target);
    resolve::moves::run_move(&mut copy, hit.user, hit.move_id, target_loc, run_opts);
    let (did_hit, raw) = copy.take_query_damage_capture().unwrap_or((false, 0));
    let ko = copy.state.at(hit.target).is_none_or(|m| m.is_fainted());
    (did_hit, raw, ko)
}

/// Re-runs the move once with event logging enabled to classify why `target`
/// did not take damage (`no_effect` vs `stopped` and a specific reason).
fn classify_non_hit(
    base: &Battle,
    hit: &HitQuery,
    target_loc: i8,
    run_opts: resolve::RunMoveOptions,
) -> (QueryStatus, &'static str) {
    let mut copy = base.clone();
    copy.rng = BattleRng::new(Seed::fast(0));
    copy.log = EventLog::new(true);
    let turn = copy.turn();
    copy.set_outcomes(vec![
        OutcomeName {
            kind: OutcomeKind::Hit,
            user: Some(hit.user),
            target: None,
            move_id: None,
            effect: None,
            hit: None,
            nth: None,
            turn,
            value: OutcomeValue::Happens(true),
        },
        OutcomeName {
            kind: OutcomeKind::Effect,
            user: None,
            target: None,
            move_id: None,
            effect: None,
            hit: None,
            nth: None,
            turn,
            value: OutcomeValue::Happens(false),
        },
    ]);
    resolve::moves::run_move(&mut copy, hit.user, hit.move_id, target_loc, run_opts);

    let events = copy.events();
    let is_target = |p: Position| p == hit.target;

    for ev in events {
        match ev {
            BattleEvent::TerrainActivate { target, terrain: Terrain::Psychic } if is_target(target.pos) => {
                return (QueryStatus::Stopped, "psychic_terrain");
            }
            BattleEvent::ActivateEffect { effect, .. } => {
                if matches!(effect, EffectName::Move(ids::WIDE_GUARD | ids::QUICK_GUARD)) {
                    return (QueryStatus::Stopped, "protect");
                }
            }
            BattleEvent::Protected { target } if is_target(target.pos) => {
                return (QueryStatus::Stopped, "protect");
            }
            BattleEvent::AbilityShow { actor, ability, .. } if is_target(actor.pos) => {
                if matches!(*ability, a::QUEENLY_MAJESTY | a::DAZZLING | a::ARMOR_TAIL) {
                    return (QueryStatus::Stopped, "priority_blocked");
                }
                return (QueryStatus::NoEffect, "ability_immunity");
            }
            BattleEvent::Immune { target } | BattleEvent::OhkoImmune { target } if is_target(target.pos) => {
                return (QueryStatus::NoEffect, "immune");
            }
            BattleEvent::StatusCant { actor, status } if actor.pos == hit.user => {
                let reason = match status {
                    Status::Sleep { .. } => "asleep",
                    Status::Freeze { .. } => "frozen",
                    Status::Paralysis => "paralyzed",
                    _ => "status",
                };
                return (QueryStatus::Stopped, reason);
            }
            BattleEvent::Cant { actor, reason } if actor.pos == hit.user => {
                let label = match reason {
                    CantReason::Flinch => "flinch",
                    CantReason::Recharge => "recharge",
                    CantReason::Taunt(_) => "taunt",
                    CantReason::Disable(_) => "disabled",
                };
                return (QueryStatus::Stopped, label);
            }
            BattleEvent::EffectCant { actor, .. } if actor.pos == hit.user => {
                return (QueryStatus::Stopped, "effect_cant");
            }
            BattleEvent::GravityCant { actor, .. } if actor.pos == hit.user => {
                return (QueryStatus::Stopped, "gravity");
            }
            BattleEvent::CantFrom { actor, .. } if actor.pos == hit.user => {
                return (QueryStatus::Stopped, "cant_move");
            }
            BattleEvent::CantNoPp { actor, .. } if actor.pos == hit.user => {
                return (QueryStatus::Stopped, "no_pp");
            }
            BattleEvent::Miss { target, .. } if is_target(target.pos) => {
                return (QueryStatus::Stopped, "invulnerable");
            }
            BattleEvent::NoTarget { .. } => {
                return (QueryStatus::Stopped, "no_target");
            }
            BattleEvent::Fail { .. } | BattleEvent::MoveFail { .. } => {
                let reason = match hit.move_id {
                    ids::FAKE_OUT => "fake_out",
                    ids::FIRST_IMPRESSION => "first_impression",
                    ids::SUCKER_PUNCH => "sucker_punch",
                    ids::THUNDERCLAP => "thunderclap",
                    ids::UPPER_HAND => "upper_hand",
                    _ => "failed",
                };
                return (QueryStatus::Stopped, reason);
            }
            _ => {}
        }
    }
    (QueryStatus::NoEffect, "no_effect")
}

/// Resolves and sorts the declared opening-turn actions on `board`.
pub fn query_order(board: &Board, actions: &[DeclaredAction]) -> OrderResult {
    // Refuse declared Mega Evolution.
    for decl in actions {
        if matches!(decl.kind, DeclaredActionKind::Move { gimmick: Some(Gimmick::MegaEvolve), .. }) {
            return OrderResult { status: QueryStatus::Unsupported, reason: "mega_evolution", actions: Vec::new() };
        }
    }

    // Check speed-relevant extra facts for every active Pokémon in the query.
    for decl in actions {
        if board.battle.state.at(decl.user).is_none() {
            return OrderResult { status: QueryStatus::Unsupported, reason: "invalid_user", actions: Vec::new() };
        }
        if let Err(missing) = check_speed_facts(&board.battle, &board.extra, decl.user) {
            return OrderResult { status: QueryStatus::Unsupported, reason: missing, actions: Vec::new() };
        }
    }

    let mut copy = board.battle.clone();
    copy.rng = BattleRng::new(Seed::fast(0));
    resolve::update_speed(&mut copy);
    let turn = copy.turn();

    // Resolve each declared action, tracking which chance effects came up for it.
    struct ResolvedItem {
        action_index: usize,
        user: Position,
        action: Action,
        chances: Vec<&'static str>,
    }

    let mut items = Vec::<ResolvedItem>::new();
    for (idx, decl) in actions.iter().enumerate() {
        let act = match to_queue_action(&copy, decl) {
            Ok(Some(a)) => a,
            Ok(None) => continue, // Pass produces no queued action.
            Err(reason) => {
                return OrderResult { status: QueryStatus::Unsupported, reason, actions: Vec::new() };
            }
        };
        // Force Quick Claw and Quick Draw to false so priority_tenths is deterministic,
        // and inspect outcome_report() to see if either came up for this action.
        copy.set_outcomes(vec![
            OutcomeName {
                kind: OutcomeKind::Effect,
                user: Some(decl.user),
                target: None,
                move_id: None,
                effect: Some("quickclaw".into()),
                hit: None,
                nth: None,
                turn,
                value: OutcomeValue::Happens(false),
            },
            OutcomeName {
                kind: OutcomeKind::Effect,
                user: Some(decl.user),
                target: None,
                move_id: None,
                effect: Some("quickdraw".into()),
                hit: None,
                nth: None,
                turn,
                value: OutcomeValue::Happens(false),
            },
        ]);
        let resolved = resolve::queue::resolve_action(&mut copy, act, false);
        let report = copy.outcome_report();
        let mut chances = Vec::new();
        for r in &report {
            if r.came_up > 0
                && let Some(eff) = r.name.effect.as_deref()
            {
                match eff {
                    "quickclaw" => chances.push("quickclaw"),
                    "quickdraw" => chances.push("quickdraw"),
                    _ => {}
                }
            }
        }
        for a in resolved.iter() {
            let entry_chances = if matches!(a.kind, ActionKind::Move { .. }) { chances.clone() } else { Vec::new() };
            items.push(ResolvedItem { action_index: idx, user: decl.user, action: *a, chances: entry_chances });
        }
    }

    // Sort deterministically by Action::sort_key() (stable sort keeps equal keys
    // in input order, never shuffled by RNG).
    items.sort_by_key(|item| item.action.sort_key());

    // Assign tie groups: equal sort_key() => same tie_group.
    let mut entries = Vec::with_capacity(items.len());
    let mut group = 0u8;
    let mut prev_key: Option<u64> = None;
    for item in items {
        let key = item.action.sort_key();
        if let Some(prev) = prev_key
            && key != prev
        {
            group += 1;
        }
        prev_key = Some(key);
        let kind = match item.action.kind {
            ActionKind::Move { .. } => "move",
            ActionKind::Switch { .. } | ActionKind::InstaSwitch { .. } => "switch",
            ActionKind::Terastallize => "terastallize",
            ActionKind::BeforeTurnMove { .. } => "before_turn_move",
            ActionKind::PriorityChargeMove { .. } => "priority_charge_move",
            _ => "other",
        };
        let priority_tenths = item.action.priority as i16 * 10 + item.action.fractional_priority as i16;
        entries.push(OrderEntry {
            action_index: item.action_index,
            user: item.user,
            kind,
            order: item.action.order,
            priority_tenths,
            speed: item.action.speed,
            tie_group: group,
            chance_effects: item.chances,
        });
    }

    OrderResult { status: QueryStatus::Ok, reason: "", actions: entries }
}
