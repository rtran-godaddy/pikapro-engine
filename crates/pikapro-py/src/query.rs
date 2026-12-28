//! Python bindings for read-only damage-roll and action-order queries:
//! `pikapro.query_hits` and `pikapro.query_order`.

use numpy::{PyArray1, PyArrayMethods, PyUntypedArrayMethods};
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString, PyTuple};

use pikapro::query::{
    Board, BoardExtra, DeclaredAction, DeclaredActionKind, FIELD_ROW_WIDTH, FieldExtra, HitQuery, HitResult,
    OrderResult, POKEMON_ROW_WIDTH, PokemonExtra, QueryStatus, SIDE_ROW_WIDTH, SideExtra, query_hit, query_order,
};
use pikapro::state::{MAX_TEAM, MoveResult, Position, SideId};
use pikapro::{Gimmick, SlotAction};
use pikapro_data::{Dex, MoveId, Nature, Stats, Type, TypeSet};

use crate::python::{PySlotAction, err, format_arg};

const POKEMON_BOARD_LEN: usize = 2 * MAX_TEAM * POKEMON_ROW_WIDTH;
const SIDE_BOARD_LEN: usize = 2 * SIDE_ROW_WIDTH;
const FIELD_BOARD_LEN: usize = FIELD_ROW_WIDTH;

struct ExtractedBoards {
    batch: usize,
    single: bool,
    pokemon: Vec<i32>,
    sides: Vec<i32>,
    field: Vec<i32>,
}

/// Extracts contiguous `i32` board arrays, accepting either a single board
/// `(2, 6, W)`, `(2, SW)`, `(FW,)` or a batch `(B, 2, 6, W)`, `(B, 2, SW)`, `(B, FW)`.
fn extract_boards(
    py: Python<'_>,
    pokemon: &Bound<'_, PyAny>,
    sides: &Bound<'_, PyAny>,
    field: &Bound<'_, PyAny>,
) -> PyResult<ExtractedBoards> {
    let np = py.import("numpy")?;
    let as_i32 = |obj: &Bound<'_, PyAny>, name: &str| -> PyResult<(Vec<usize>, Vec<i32>)> {
        let arr = np.call_method1("ascontiguousarray", (obj, np.getattr("int32")?))?;
        let arr = arr
            .cast::<numpy::PyArrayDyn<i32>>()
            .map_err(|_| PyTypeError::new_err(format!("{name} must be an int32 array")))?;
        let shape = arr.shape().to_vec();
        let data = arr.readonly().as_slice().map_err(|_| err(format!("{name} must be contiguous")))?.to_vec();
        Ok((shape, data))
    };

    let (p_shape, p_data) = as_i32(pokemon, "pokemon")?;
    let (s_shape, s_data) = as_i32(sides, "sides")?;
    let (f_shape, f_data) = as_i32(field, "field")?;

    let (batch, single) = match p_shape.as_slice() {
        [2, 6, w] if *w == POKEMON_ROW_WIDTH => {
            if s_shape != [2, SIDE_ROW_WIDTH] {
                return Err(PyValueError::new_err(format!(
                    "sides must have shape (2, {SIDE_ROW_WIDTH}), got {s_shape:?}"
                )));
            }
            if f_shape != [FIELD_ROW_WIDTH] {
                return Err(PyValueError::new_err(format!(
                    "field must have shape ({FIELD_ROW_WIDTH},), got {f_shape:?}"
                )));
            }
            (1, true)
        }
        [b, 2, 6, w] if *w == POKEMON_ROW_WIDTH => {
            if s_shape != [*b, 2, SIDE_ROW_WIDTH] {
                return Err(PyValueError::new_err(format!(
                    "sides must have shape ({b}, 2, {SIDE_ROW_WIDTH}), got {s_shape:?}"
                )));
            }
            if f_shape != [*b, FIELD_ROW_WIDTH] {
                return Err(PyValueError::new_err(format!(
                    "field must have shape ({b}, {FIELD_ROW_WIDTH}), got {f_shape:?}"
                )));
            }
            (*b, false)
        }
        _ => {
            return Err(PyValueError::new_err(format!(
                "pokemon must have shape (2, 6, {POKEMON_ROW_WIDTH}) or (B, 2, 6, {POKEMON_ROW_WIDTH}), got {p_shape:?}"
            )));
        }
    };

    Ok(ExtractedBoards { batch, single, pokemon: p_data, sides: s_data, field: f_data })
}

fn slot_name(p: Position) -> String {
    format!("p{}{}", p.side.index() + 1, ["a", "b"][p.slot as usize])
}

fn parse_position(obj: &Bound<'_, PyAny>, active_per_side: usize) -> PyResult<Position> {
    if let Ok(s) = obj.extract::<String>() {
        let bad = || {
            PyValueError::new_err(format!(
                "slot must be p1a, p2a{}, got {s:?}",
                if active_per_side > 1 { ", p1b or p2b" } else { "" }
            ))
        };
        let (side, slot) = s.split_at_checked(2).ok_or_else(bad)?;
        let side = match side {
            "p1" => SideId::P1,
            "p2" => SideId::P2,
            _ => return Err(bad()),
        };
        let slot = ["a", "b"].iter().take(active_per_side).position(|&c| c == slot).ok_or_else(bad)?;
        return Ok(Position::new(side, slot as u8));
    }
    if let Ok((side, slot)) = obj.extract::<(usize, usize)>() {
        if side < 2 && slot < active_per_side {
            return Ok(Position::new(SideId::BOTH[side], slot as u8));
        }
        return Err(PyValueError::new_err(format!("slot ({side}, {slot}) out of range")));
    }
    Err(PyTypeError::new_err("slot must be a string ('p1a', ...) or (side, slot) tuple"))
}

fn parse_mon_key(obj: &Bound<'_, PyAny>) -> PyResult<(usize, usize)> {
    if let Ok((side, pos)) = obj.extract::<(usize, usize)>() {
        if side < 2 && pos < MAX_TEAM {
            return Ok((side, pos));
        }
        return Err(PyValueError::new_err(format!("pokemon key ({side}, {pos}) out of range")));
    }
    if let Ok(s) = obj.extract::<String>() {
        let b = s.as_bytes();
        if b.len() == 3 && b[0] == b'p' && (b[1] == b'1' || b[1] == b'2') {
            let side = (b[1] - b'1') as usize;
            let pos = match b[2] {
                b'a' => 0,
                b'b' => 1,
                b'0'..=b'5' => (b[2] - b'0') as usize,
                _ => return Err(PyValueError::new_err(format!("invalid pokemon key {s:?}"))),
            };
            return Ok((side, pos));
        }
        if let Some((side_s, pos_s)) = s.split_once(':') {
            let side = match side_s {
                "p1" | "0" => 0,
                "p2" | "1" => 1,
                _ => return Err(PyValueError::new_err(format!("invalid pokemon key {s:?}"))),
            };
            let pos: usize = pos_s.parse().map_err(|_| PyValueError::new_err(format!("invalid pokemon key {s:?}")))?;
            if pos < MAX_TEAM {
                return Ok((side, pos));
            }
        }
        return Err(PyValueError::new_err(format!("invalid pokemon key {s:?}")));
    }
    Err(PyTypeError::new_err("pokemon extra key must be (side, pos) or 'p1a'/'p2b'"))
}

fn parse_move_id(obj: &Bound<'_, PyAny>, dex: &Dex) -> PyResult<MoveId> {
    if let Ok(name) = obj.extract::<String>() {
        return dex.move_by_name(&name).ok_or_else(|| PyValueError::new_err(format!("unknown move {name:?}")));
    }
    if let Ok(id) = obj.extract::<isize>() {
        if id >= 0 && (id as usize) < dex.moves.len() {
            return Ok(MoveId(id as u16));
        }
        return Err(PyValueError::new_err(format!("move id {id} out of range")));
    }
    Err(PyTypeError::new_err("move must be a move name (str) or move id (int)"))
}

fn parse_type(obj: &Bound<'_, PyAny>) -> PyResult<Type> {
    if let Ok(name) = obj.extract::<String>() {
        // The typeless type a Pokemon has after Burn Up is not a set's.
        if name.eq_ignore_ascii_case("unknown") || name == Type::Unknown.name() {
            return Ok(Type::Unknown);
        }
        return Type::from_name(&name).ok_or_else(|| PyValueError::new_err(format!("unknown type {name:?}")));
    }
    if let Ok(v) = obj.extract::<isize>() {
        return match v {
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
            _ => Err(PyValueError::new_err(format!("type id {v} out of range"))),
        };
    }
    Err(PyTypeError::new_err("type must be a type name (str) or type id (int)"))
}

fn parse_gimmick(obj: Option<&Bound<'_, PyAny>>) -> PyResult<Option<Gimmick>> {
    let Some(obj) = obj.filter(|o| !o.is_none()) else { return Ok(None) };
    let s = obj.extract::<String>()?;
    match s.as_str() {
        "terastallize" | "tera" => Ok(Some(Gimmick::Terastallize)),
        "mega" | "megaevolve" => Ok(Some(Gimmick::MegaEvolve)),
        _ => Err(PyValueError::new_err(format!("unknown gimmick {s:?}"))),
    }
}

fn parse_type_set(v: &Bound<'_, PyAny>, name: &str) -> PyResult<TypeSet> {
    let mut types = Vec::new();
    for item in v.try_iter()? {
        types.push(parse_type(&item?)?);
    }
    match types.as_slice() {
        [t1] => Ok(TypeSet::mono(*t1)),
        [t1, t2] => Ok(TypeSet::dual(*t1, *t2)),
        _ => Err(PyValueError::new_err(format!("{name} must have 1 or 2 types"))),
    }
}

/// Six numbers, `[hp, atk, def, spa, spd, spe]`.
fn parse_spread(v: &Bound<'_, PyAny>, name: &str) -> PyResult<Stats<u8>> {
    let n = v.extract::<Vec<u8>>()?;
    let [hp, atk, def, spa, spd, spe] = n[..] else {
        return Err(PyValueError::new_err(format!("{name} must have 6 values")));
    };
    Ok(Stats::new(hp, atk, def, spa, spd, spe))
}

fn parse_pokemon_extra(d: &Bound<'_, PyDict>, dex: &Dex, active_per_side: usize) -> PyResult<PokemonExtra> {
    let mut ex = PokemonExtra::default();
    let get = |k: &str| -> PyResult<Option<Bound<'_, PyAny>>> { Ok(d.get_item(k)?.filter(|v| !v.is_none())) };

    if let Some(v) = get("times_attacked")? {
        ex.times_attacked = Some(v.extract::<u8>()?);
    }
    if let Some(v) = get("supreme_overlord")? {
        ex.supreme_overlord = Some(v.extract::<u8>()?);
    }
    if let Some(v) = get("disguise_busted")? {
        ex.disguise_busted = Some(v.extract::<bool>()?);
    }
    if let Some(v) = get("protean_used")? {
        ex.protean_used = Some(v.extract::<bool>()?);
    }
    if let Some(v) = d.get_item("choice_lock")? {
        ex.choice_lock = Some(if v.is_none() { None } else { Some(parse_move_id(&v, dex)?) });
    }
    if let Some(v) = get("pre_tera_types")? {
        ex.pre_tera_types = Some(parse_type_set(&v, "pre_tera_types")?);
    }
    if let Some(v) = get("evs")? {
        ex.evs = Some(parse_spread(&v, "evs")?);
    }
    if let Some(v) = get("ivs")? {
        ex.ivs = Some(parse_spread(&v, "ivs")?);
    }
    if let Some(v) = get("nature")? {
        let name = v.extract::<String>()?;
        let nature = Nature::from_name(&name);
        ex.nature = Some(nature.ok_or_else(|| PyValueError::new_err(format!("unknown nature {name:?}")))?);
    }
    if let Some(v) = get("transform_species")? {
        let name = v.extract::<String>()?;
        let species = dex.species_by_name(&name);
        ex.transform_species = Some(species.ok_or_else(|| PyValueError::new_err(format!("unknown species {name:?}")))?);
    }
    if let Some(v) = get("original_types")? {
        ex.original_types = Some(parse_type_set(&v, "original_types")?);
    }
    if let Some(v) = d.get_item("added_type")? {
        ex.added_type = Some(if v.is_none() { None } else { Some(parse_type(&v)?) });
    }
    if let Some(v) = get("stellar_boosted")? {
        ex.stellar_boosted = Some(v.extract::<u32>()?);
    }
    if let Some(v) = get("substitute_hp_halves")? {
        ex.substitute_hp_halves = Some(v.extract::<u16>()?);
    } else if let Some(v) = get("substitute_hp")? {
        ex.substitute_hp_halves = Some(v.extract::<u16>()?.saturating_mul(2));
    }
    if let Some(v) = get("unburden")? {
        ex.unburden = Some(v.extract::<bool>()?);
    }
    if let Some(v) = get("active_move_actions")? {
        ex.active_move_actions = Some(v.extract::<u8>()?);
    }
    if let Some(v) = get("move_last_turn")? {
        let s = v.extract::<String>()?;
        ex.move_last_turn = Some(match s.to_ascii_lowercase().as_str() {
            "undefined" | "none" => MoveResult::Undefined,
            "null" => MoveResult::Null,
            "failed" | "false" => MoveResult::Failed,
            "succeeded" | "true" => MoveResult::Succeeded,
            _ => return Err(PyValueError::new_err(format!("unknown move_last_turn {s:?}"))),
        });
    }
    if let Some(v) = get("paradox_stat")? {
        let stat = if let Ok(s) = v.extract::<String>() {
            match s.to_ascii_lowercase().as_str() {
                "atk" => 0,
                "def" => 1,
                "spa" => 2,
                "spd" => 3,
                "spe" => 4,
                _ => return Err(PyValueError::new_err(format!("unknown paradox_stat {s:?}"))),
            }
        } else {
            let n = v.extract::<u8>()?;
            if n > 4 {
                return Err(PyValueError::new_err(format!("paradox_stat {n} out of range (0..=4)")));
            }
            n
        };
        ex.paradox_stat = Some(stat);
    }
    if let Some(v) = get("slow_start")? {
        ex.slow_start = Some(v.extract::<u8>()?);
    }
    if let Some(v) = get("fury_cutter")? {
        ex.fury_cutter = Some(v.extract::<u8>()?);
    }
    if let Some(v) = get("rollout_hits")? {
        ex.rollout_hits = Some(v.extract::<u8>()?);
    }
    if let Some(v) = d.get_item("metronome_move")? {
        ex.metronome_move = Some(if v.is_none() { None } else { Some(parse_move_id(&v, dex)?) });
    }
    if let Some(v) = get("metronome_count")? {
        ex.metronome_count = Some(v.extract::<u8>()?);
    }
    if let Some(v) = get("stockpile_layers")? {
        ex.stockpile_layers = Some(v.extract::<u8>()?);
    }
    if let Some(v) = get("helping_hand")? {
        ex.helping_hand = Some(v.extract::<u8>()?);
    }
    if let Some(v) = get("used_moves")? {
        ex.used_moves = Some(v.extract::<u8>()?);
    }
    if let Some(v) = get("ate_berry")? {
        ex.ate_berry = Some(v.extract::<bool>()?);
    }
    if let Some(v) = get("hurt_this_turn")? {
        ex.hurt_this_turn = Some(v.extract::<bool>()?);
    }
    if let Some(v) = get("damaged_by")? {
        ex.damaged_by = Some(v.extract::<u16>()?);
    }
    if let Some(v) = get("stats_lowered_this_turn")? {
        ex.stats_lowered_this_turn = Some(v.extract::<bool>()?);
    }
    if let Some(v) = get("counter_damage")? {
        ex.counter_damage = Some(v.extract::<u16>()?);
    }
    if let Some(v) = d.get_item("counter_slot")? {
        ex.counter_slot = Some(if v.is_none() { None } else { Some(parse_position(&v, active_per_side)?) });
    }
    if let Some(v) = get("mirror_coat_damage")? {
        ex.mirror_coat_damage = Some(v.extract::<u16>()?);
    }
    if let Some(v) = d.get_item("mirror_coat_slot")? {
        ex.mirror_coat_slot = Some(if v.is_none() { None } else { Some(parse_position(&v, active_per_side)?) });
    }
    if let Some(v) = get("charge_move")? {
        ex.charge_move = Some(parse_move_id(&v, dex)?);
    }
    if let Some(v) = get("charge_target")? {
        ex.charge_target = Some(parse_position(&v, active_per_side)?);
    }
    if let Some(v) = get("locked_move")? {
        ex.locked_move = Some(parse_move_id(&v, dex)?);
    }
    if let Some(v) = get("encore_move")? {
        ex.encore_move = Some(parse_move_id(&v, dex)?);
    }
    if let Some(v) = get("disable_move")? {
        ex.disable_move = Some(parse_move_id(&v, dex)?);
    }
    Ok(ex)
}

fn parse_board_extra(obj: &Bound<'_, PyAny>, dex: &Dex, active_per_side: usize) -> PyResult<BoardExtra> {
    if obj.is_none() {
        return Ok(BoardExtra::default());
    }
    let d = obj.cast::<PyDict>().map_err(|_| PyTypeError::new_err("each board's extra must be a dict or None"))?;
    let mut ex = BoardExtra::default();

    if let Some(mons) = d.get_item("pokemon")?.filter(|v| !v.is_none()) {
        let mons = mons.cast::<PyDict>().map_err(|_| PyTypeError::new_err("extra['pokemon'] must be a dict"))?;
        for (k, v) in mons.iter() {
            let (side, pos) = parse_mon_key(&k)?;
            let md = v.cast::<PyDict>().map_err(|_| PyTypeError::new_err("extra['pokemon'][k] must be a dict"))?;
            ex.pokemon[side][pos] = parse_pokemon_extra(md, dex, active_per_side)?;
        }
    }
    if let Some(sides) = d.get_item("sides")?.filter(|v| !v.is_none()) {
        if let Ok(sd) = sides.cast::<PyDict>() {
            for (k, v) in sd.iter() {
                let side = if let Ok(i) = k.extract::<usize>() {
                    i
                } else {
                    match k.extract::<String>()?.as_str() {
                        "p1" => 0,
                        "p2" => 1,
                        other => return Err(PyValueError::new_err(format!("invalid side key {other:?}"))),
                    }
                };
                if side >= 2 {
                    return Err(PyValueError::new_err(format!("side {side} out of range")));
                }
                let entry = v.cast::<PyDict>()?;
                if let Some(f) = entry.get_item("fainted_last_turn")?.filter(|x| !x.is_none()) {
                    ex.sides[side] = SideExtra { fainted_last_turn: Some(f.extract::<bool>()?) };
                }
            }
        } else {
            for (side, item) in sides.try_iter()?.enumerate() {
                if side >= 2 {
                    return Err(PyValueError::new_err("extra['sides'] has at most 2 entries"));
                }
                let item = item?;
                if item.is_none() {
                    continue;
                }
                let entry = item.cast::<PyDict>()?;
                if let Some(f) = entry.get_item("fainted_last_turn")?.filter(|x| !x.is_none()) {
                    ex.sides[side] = SideExtra { fainted_last_turn: Some(f.extract::<bool>()?) };
                }
            }
        }
    }
    if let Some(field) = d.get_item("field")?.filter(|v| !v.is_none()) {
        let fd = field.cast::<PyDict>().map_err(|_| PyTypeError::new_err("extra['field'] must be a dict"))?;
        let mut fe = FieldExtra::default();
        if let Some(v) = fd.get_item("last_successful_move")? {
            fe.last_successful_move = Some(if v.is_none() { None } else { Some(parse_move_id(&v, dex)?) });
        }
        if let Some(v) = fd.get_item("echoed_voice")?.filter(|x| !x.is_none()) {
            fe.echoed_voice = Some(v.extract::<(u8, u8)>()?);
        } else if let (Some(t), Some(m)) = (
            fd.get_item("echoed_voice_turns")?.filter(|x| !x.is_none()),
            fd.get_item("echoed_voice_multiplier")?.filter(|x| !x.is_none()),
        ) {
            fe.echoed_voice = Some((t.extract::<u8>()?, m.extract::<u8>()?));
        }
        ex.field = fe;
    }

    Ok(ex)
}

pub(crate) fn parse_extras(
    extra: Option<&Bound<'_, PyAny>>,
    batch: usize,
    single: bool,
    dex: &Dex,
    active_per_side: usize,
) -> PyResult<Vec<BoardExtra>> {
    let Some(extra) = extra.filter(|e| !e.is_none()) else {
        return Ok(vec![BoardExtra::default(); batch]);
    };
    if single && extra.is_instance_of::<PyDict>() {
        return Ok(vec![parse_board_extra(extra, dex, active_per_side)?]);
    }
    let mut out = Vec::with_capacity(batch);
    for item in extra.try_iter()? {
        out.push(parse_board_extra(&item?, dex, active_per_side)?);
    }
    if out.len() != batch {
        return Err(PyValueError::new_err(format!("extra has {} entries, expected {batch}", out.len())));
    }
    Ok(out)
}

/// Action specification before resolving a `SlotAction`'s move index against a board's moves.
#[derive(Clone, Copy, Debug)]
enum ParsedAction {
    Declared(DeclaredAction),
    SlotMove { user: Position, slot: u8, target_loc: Option<i8>, gimmick: Option<Gimmick> },
}

fn resolve_parsed_action(action: ParsedAction, board: &Board) -> Option<DeclaredAction> {
    match action {
        ParsedAction::Declared(d) => Some(d),
        ParsedAction::SlotMove { user, slot, target_loc, gimmick } => {
            let mon = board.state().at(user)?;
            let move_id = mon.moves.get(slot as usize)?.id;
            let target = target_loc.and_then(|loc| {
                if loc > 0 {
                    Some(Position::new(user.side.foe(), (loc - 1) as u8))
                } else if loc < 0 {
                    Some(Position::new(user.side, (-loc - 1) as u8))
                } else {
                    None
                }
            });
            Some(DeclaredAction { user, kind: DeclaredActionKind::Move { move_id, target, gimmick } })
        }
    }
}

fn parse_action_entry(obj: &Bound<'_, PyAny>, dex: &Dex, active_per_side: usize) -> PyResult<ParsedAction> {
    if let Ok(d) = obj.cast::<PyDict>() {
        let user_obj = d.get_item("user")?.ok_or_else(|| PyValueError::new_err("action dict needs 'user'"))?;
        let user = parse_position(&user_obj, active_per_side)?;
        let kind: String =
            d.get_item("kind")?.ok_or_else(|| PyValueError::new_err("action dict needs 'kind'"))?.extract()?;
        return match kind.as_str() {
            "pass" => Ok(ParsedAction::Declared(DeclaredAction { user, kind: DeclaredActionKind::Pass })),
            "switch" => {
                let idx: u8 = d
                    .get_item("team_index")?
                    .or(d.get_item("index")?)
                    .ok_or_else(|| PyValueError::new_err("switch action needs 'team_index' or 'index'"))?
                    .extract()?;
                Ok(ParsedAction::Declared(DeclaredAction {
                    user,
                    kind: DeclaredActionKind::Switch { team_index: idx },
                }))
            }
            "move" => {
                let mv = d.get_item("move")?.ok_or_else(|| PyValueError::new_err("move action needs 'move'"))?;
                let move_id = parse_move_id(&mv, dex)?;
                let target = match d.get_item("target")?.filter(|v| !v.is_none()) {
                    Some(t) => Some(parse_position(&t, active_per_side)?),
                    None => None,
                };
                let gimmick = parse_gimmick(d.get_item("gimmick")?.as_ref())?;
                Ok(ParsedAction::Declared(DeclaredAction {
                    user,
                    kind: DeclaredActionKind::Move { move_id, target, gimmick },
                }))
            }
            other => Err(PyValueError::new_err(format!("unknown action kind {other:?}"))),
        };
    }

    // Tuple/list form: (user, action)
    let seq: Vec<Bound<'_, PyAny>> = obj.try_iter()?.collect::<PyResult<_>>()?;
    if seq.len() != 2 {
        return Err(PyValueError::new_err("an action entry must be a dict or (user, action) pair"));
    }
    let user = parse_position(&seq[0], active_per_side)?;
    let act = &seq[1];

    // SlotAction
    if let Ok(sa) = act.cast::<PySlotAction>() {
        return match sa.get().inner {
            SlotAction::Pass => Ok(ParsedAction::Declared(DeclaredAction { user, kind: DeclaredActionKind::Pass })),
            SlotAction::Switch(idx) => Ok(ParsedAction::Declared(DeclaredAction {
                user,
                kind: DeclaredActionKind::Switch { team_index: idx },
            })),
            SlotAction::Move { index, target, gimmick } => {
                let target_loc = target.map(|t| match t {
                    pikapro::Target::Foe(s) => s as i8 + 1,
                    pikapro::Target::Ally(s) => -(s as i8 + 1),
                });
                Ok(ParsedAction::SlotMove { user, slot: index, target_loc, gimmick })
            }
        };
    }

    // String "pass"
    if let Ok(s) = act.cast::<PyString>() {
        if s.to_str()? == "pass" {
            return Ok(ParsedAction::Declared(DeclaredAction { user, kind: DeclaredActionKind::Pass }));
        }
        return Err(PyValueError::new_err(format!("unsupported action string {:?}", s.to_str()?)));
    }

    // Tuple: ("move", move_id_or_name[, target[, gimmick]]) | ("switch", team_index) | ("pass",)
    let parts: Vec<Bound<'_, PyAny>> = act.try_iter()?.collect::<PyResult<_>>()?;
    if parts.is_empty() {
        return Err(PyValueError::new_err("empty action tuple"));
    }
    let kind: String = parts[0].extract()?;
    match kind.as_str() {
        "pass" => Ok(ParsedAction::Declared(DeclaredAction { user, kind: DeclaredActionKind::Pass })),
        "switch" => {
            if parts.len() != 2 {
                return Err(PyValueError::new_err("switch action must be ('switch', team_index)"));
            }
            let team_index: u8 = parts[1].extract()?;
            Ok(ParsedAction::Declared(DeclaredAction { user, kind: DeclaredActionKind::Switch { team_index } }))
        }
        "move" => {
            if !(2..=4).contains(&parts.len()) {
                return Err(PyValueError::new_err("move action must be ('move', move[, target[, gimmick]])"));
            }
            let move_id = parse_move_id(&parts[1], dex)?;
            let target = if parts.len() >= 3 && !parts[2].is_none() {
                Some(parse_position(&parts[2], active_per_side)?)
            } else {
                None
            };
            let gimmick = if parts.len() >= 4 { parse_gimmick(Some(&parts[3]))? } else { None };
            Ok(ParsedAction::Declared(DeclaredAction {
                user,
                kind: DeclaredActionKind::Move { move_id, target, gimmick },
            }))
        }
        other => Err(PyValueError::new_err(format!("unknown action kind {other:?}"))),
    }
}

struct ParsedHit {
    board: usize,
    user: Position,
    move_id: MoveId,
    target: Position,
    crit: bool,
    actions: Vec<ParsedAction>,
}

fn parse_hits(hits: &Bound<'_, PyAny>, dex: &Dex, active_per_side: usize) -> PyResult<Vec<ParsedHit>> {
    let mut out = Vec::new();
    for item in hits.try_iter()? {
        let item = item?;
        if let Ok(d) = item.cast::<PyDict>() {
            let board: usize = d.get_item("board")?.map(|v| v.extract()).transpose()?.unwrap_or(0);
            let user = parse_position(
                &d.get_item("user")?.ok_or_else(|| PyValueError::new_err("hit dict needs 'user'"))?,
                active_per_side,
            )?;
            let move_id = parse_move_id(
                &d.get_item("move")?.ok_or_else(|| PyValueError::new_err("hit dict needs 'move'"))?,
                dex,
            )?;
            let target = parse_position(
                &d.get_item("target")?.ok_or_else(|| PyValueError::new_err("hit dict needs 'target'"))?,
                active_per_side,
            )?;
            let crit: bool = d.get_item("crit")?.map(|v| v.extract()).transpose()?.unwrap_or(false);
            let mut actions = Vec::new();
            if let Some(acts) = d.get_item("actions")?.filter(|v| !v.is_none()) {
                for a in acts.try_iter()? {
                    actions.push(parse_action_entry(&a?, dex, active_per_side)?);
                }
            }
            out.push(ParsedHit { board, user, move_id, target, crit, actions });
        } else {
            let parts: Vec<Bound<'_, PyAny>> = item.try_iter()?.collect::<PyResult<_>>()?;
            if !(5..=6).contains(&parts.len()) {
                return Err(PyValueError::new_err(
                    "each hit must be (board, user, move, target, crit[, actions]) or a dict",
                ));
            }
            let board: usize = parts[0].extract()?;
            let user = parse_position(&parts[1], active_per_side)?;
            let move_id = parse_move_id(&parts[2], dex)?;
            let target = parse_position(&parts[3], active_per_side)?;
            let crit: bool = parts[4].extract()?;
            let mut actions = Vec::new();
            if parts.len() == 6 && !parts[5].is_none() {
                for a in parts[5].try_iter()? {
                    actions.push(parse_action_entry(&a?, dex, active_per_side)?);
                }
            }
            out.push(ParsedHit { board, user, move_id, target, crit, actions });
        }
    }
    Ok(out)
}

/// Evaluates all 16 damage rolls (`85..=100`) for each declared hit on a batch
/// of described boards, using the engine's own move pipeline (`run_move`) with
/// the GIL released.
///
/// Each entry of `hits` is `(board, user, move, target, crit[, declared_actions])`
/// or a dict with those keys. Returns a dict with keys `status`, `reason`,
/// `damage` (`(H, 16)` int32, raw damage before HP cap), `hp_before` (`(H,)` int32),
/// and `ko` (`(H, 16)` bool).
#[pyfunction]
#[pyo3(signature = (format, pokemon, sides, field, extra, hits))]
fn query_hits<'py>(
    py: Python<'py>,
    format: &str,
    pokemon: &Bound<'py, PyAny>,
    sides: &Bound<'py, PyAny>,
    field: &Bound<'py, PyAny>,
    extra: Option<&Bound<'py, PyAny>>,
    hits: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyDict>> {
    let format = format_arg(format)?;
    let active = format.active_per_side();
    let ExtractedBoards { batch, single, pokemon: p_data, sides: s_data, field: f_data } =
        extract_boards(py, pokemon, sides, field)?;
    let extras = parse_extras(extra, batch, single, format.dex, active)?;
    let parsed_hits = parse_hits(hits, format.dex, active)?;

    let results: Vec<HitResult> = py.detach(move || {
        let boards: Vec<Result<Board, &'static str>> = (0..batch)
            .map(|b| {
                let p = &p_data[b * POKEMON_BOARD_LEN..][..POKEMON_BOARD_LEN];
                let s = &s_data[b * SIDE_BOARD_LEN..][..SIDE_BOARD_LEN];
                let f = &f_data[b * FIELD_BOARD_LEN..][..FIELD_BOARD_LEN];
                Board::from_arrays(format.clone(), p, s, f, extras[b])
            })
            .collect();

        parsed_hits
            .iter()
            .map(|h| {
                let Some(board_res) = boards.get(h.board) else {
                    return HitResult {
                        status: QueryStatus::Unsupported,
                        reason: "bad_board",
                        damage: [0; 16],
                        hp_before: 0,
                        ko: [false; 16],
                    };
                };
                let Ok(board) = board_res else {
                    return HitResult {
                        status: QueryStatus::Unsupported,
                        reason: board_res.as_ref().unwrap_err(),
                        damage: [0; 16],
                        hp_before: 0,
                        ko: [false; 16],
                    };
                };
                let Some(declared_actions) =
                    h.actions.iter().map(|&a| resolve_parsed_action(a, board)).collect::<Option<Vec<_>>>()
                else {
                    return HitResult {
                        status: QueryStatus::Unsupported,
                        reason: "invalid_action",
                        damage: [0; 16],
                        hp_before: 0,
                        ko: [false; 16],
                    };
                };
                let q = HitQuery { user: h.user, move_id: h.move_id, target: h.target, crit: h.crit, declared_actions };
                query_hit(board, &q)
            })
            .collect()
    });

    let n = results.len();
    let statuses: Vec<&'static str> = results.iter().map(|r| r.status.as_str()).collect();
    let reasons: Vec<&'static str> = results.iter().map(|r| r.reason).collect();
    let mut damage = Vec::with_capacity(n * 16);
    let mut hp_before = Vec::with_capacity(n);
    let mut ko = Vec::with_capacity(n * 16);
    for r in &results {
        for &d in &r.damage {
            damage.push(d as i32);
        }
        hp_before.push(r.hp_before as i32);
        ko.extend_from_slice(&r.ko);
    }

    let out = PyDict::new(py);
    out.set_item("status", statuses)?;
    out.set_item("reason", reasons)?;
    out.set_item("damage", PyArray1::from_vec(py, damage).reshape([n, 16])?)?;
    out.set_item("hp_before", PyArray1::from_vec(py, hp_before))?;
    out.set_item("ko", PyArray1::from_vec(py, ko).reshape([n, 16])?)?;
    Ok(out)
}

fn parse_order_actions(
    actions: &Bound<'_, PyAny>,
    batch: usize,
    single: bool,
    dex: &Dex,
    active_per_side: usize,
) -> PyResult<Vec<Vec<ParsedAction>>> {
    let items: Vec<Bound<'_, PyAny>> = actions.try_iter()?.collect::<PyResult<_>>()?;
    if single {
        if items.is_empty() {
            return Ok(vec![Vec::new()]);
        }
        // Accept either a flat list of actions for the single board, or [board0_actions].
        let is_single_board_list = items.len() == 1
            && items[0].is_instance_of::<PyList>()
            && !items[0].is_instance_of::<PyDict>()
            && !items[0].is_instance_of::<PyTuple>();
        if is_single_board_list {
            let mut board_acts = Vec::new();
            for a in items[0].try_iter()? {
                board_acts.push(parse_action_entry(&a?, dex, active_per_side)?);
            }
            return Ok(vec![board_acts]);
        }
        let mut board_acts = Vec::with_capacity(items.len());
        for item in &items {
            board_acts.push(parse_action_entry(item, dex, active_per_side)?);
        }
        return Ok(vec![board_acts]);
    }
    if items.len() != batch {
        return Err(PyValueError::new_err(format!("actions has {} boards, expected {batch}", items.len())));
    }
    let mut out = Vec::with_capacity(batch);
    for board_item in &items {
        let mut board_acts = Vec::new();
        for a in board_item.try_iter()? {
            board_acts.push(parse_action_entry(&a?, dex, active_per_side)?);
        }
        out.push(board_acts);
    }
    Ok(out)
}

/// Resolves and sorts the declared opening-turn actions on a batch of described
/// boards, returning deterministic sort keys, tie groups, and chance effects
/// (such as Quick Claw / Quick Draw), with the GIL released.
///
/// Returns a dict with keys `status` (`list[str]`), `reason` (`list[str]`),
/// and `actions` (`list[list[dict]]`, one list of resolved action dicts per board).
#[pyfunction(name = "query_order")]
#[pyo3(signature = (format, pokemon, sides, field, extra, actions))]
fn query_order_py<'py>(
    py: Python<'py>,
    format: &str,
    pokemon: &Bound<'py, PyAny>,
    sides: &Bound<'py, PyAny>,
    field: &Bound<'py, PyAny>,
    extra: Option<&Bound<'py, PyAny>>,
    actions: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyDict>> {
    let format = format_arg(format)?;
    let active = format.active_per_side();
    let ExtractedBoards { batch, single, pokemon: p_data, sides: s_data, field: f_data } =
        extract_boards(py, pokemon, sides, field)?;
    let extras = parse_extras(extra, batch, single, format.dex, active)?;
    let parsed_actions = parse_order_actions(actions, batch, single, format.dex, active)?;

    let results: Vec<OrderResult> = py.detach(move || {
        (0..batch)
            .map(|b| {
                let p = &p_data[b * POKEMON_BOARD_LEN..][..POKEMON_BOARD_LEN];
                let s = &s_data[b * SIDE_BOARD_LEN..][..SIDE_BOARD_LEN];
                let f = &f_data[b * FIELD_BOARD_LEN..][..FIELD_BOARD_LEN];
                let board = match Board::from_arrays(format.clone(), p, s, f, extras[b]) {
                    Ok(board) => board,
                    Err(reason) => {
                        return OrderResult { status: QueryStatus::Unsupported, reason, actions: Vec::new() };
                    }
                };
                let mut resolved = Vec::with_capacity(parsed_actions[b].len());
                for &pa in &parsed_actions[b] {
                    match resolve_parsed_action(pa, &board) {
                        Some(d) => resolved.push(d),
                        None => {
                            return OrderResult {
                                status: QueryStatus::Unsupported,
                                reason: "invalid_action",
                                actions: Vec::new(),
                            };
                        }
                    }
                }
                query_order(&board, &resolved)
            })
            .collect()
    });

    let statuses: Vec<&'static str> = results.iter().map(|r| r.status.as_str()).collect();
    let reasons: Vec<&'static str> = results.iter().map(|r| r.reason).collect();
    let boards_py = PyList::empty(py);
    for r in &results {
        let list = PyList::empty(py);
        for entry in &r.actions {
            let d = PyDict::new(py);
            d.set_item("action_index", entry.action_index)?;
            d.set_item("user", slot_name(entry.user))?;
            d.set_item("kind", entry.kind)?;
            d.set_item("order", entry.order)?;
            d.set_item("priority_tenths", entry.priority_tenths)?;
            d.set_item("speed", entry.speed)?;
            d.set_item("tie_group", entry.tie_group)?;
            d.set_item("chance_effects", &entry.chance_effects)?;
            list.append(d)?;
        }
        boards_py.append(list)?;
    }

    let out = PyDict::new(py);
    out.set_item("status", statuses)?;
    out.set_item("reason", reasons)?;
    out.set_item("actions", boards_py)?;
    Ok(out)
}

pub(crate) fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(query_hits, m)?)?;
    m.add_function(wrap_pyfunction!(query_order_py, m)?)?;
    Ok(())
}
