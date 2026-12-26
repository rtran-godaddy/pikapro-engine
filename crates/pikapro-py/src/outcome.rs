//! Named outcomes as Python dicts (`Battle.set_outcomes`,
//! `Battle.outcome_report`, `Battle.recorded_outcomes`).

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString};

use pikapro::util::StackVec;
use pikapro::{Battle, OutcomeKind, OutcomeName, OutcomeReport, OutcomeStatus, OutcomeValue, Position, SideId};
use pikapro_data::{Dex, to_id};

use crate::python::{arg, err};

/// Each kind's name and the keys that say what it is about.
const KINDS: [(OutcomeKind, &str, &[&str]); 7] = [
    (OutcomeKind::Hit, "hit", &["user", "target", "move", "hit"]),
    (OutcomeKind::Crit, "crit", &["user", "target", "move", "hit"]),
    (OutcomeKind::Damage, "damage", &["user", "target", "move", "hit", "effect"]),
    (OutcomeKind::Effect, "effect", &["user", "target", "move", "hit", "effect"]),
    (OutcomeKind::SpeedTie, "speed_tie", &["effect"]),
    (OutcomeKind::Turns, "turns", &["user", "target", "effect"]),
    (OutcomeKind::Hits, "hits", &["user", "move"]),
];

fn int<'a, 'py, T: FromPyObject<'a, 'py>>(v: &'a Bound<'py, PyAny>, what: &str) -> PyResult<T> {
    arg::int_or(v, what, |got| err(format!("{what}={got} is out of range")))
}

fn position(text: &str, slots: usize) -> PyResult<Position> {
    let bad = || err(format!("a slot is p1a, p2a{}, got {text:?}", if slots > 1 { ", p1b or p2b" } else { "" }));
    let (side, slot) = text.split_at_checked(2).ok_or_else(bad)?;
    let side = match side {
        "p1" => SideId::P1,
        "p2" => SideId::P2,
        _ => return Err(bad()),
    };
    let slot = ["a", "b"].iter().take(slots).position(|&s| s == slot).ok_or_else(bad)?;
    Ok(Position::new(side, slot as u8))
}

fn slot_name(p: Position) -> String {
    // A recorded draw can name a Pokémon off the field by its team
    // position (`p1c` and up).
    format!("p{}{}", p.side.index() + 1, char::from(b'a' + p.slot))
}

fn value(kind: OutcomeKind, v: &Bound<'_, PyAny>, slots: usize) -> PyResult<OutcomeValue> {
    match kind {
        OutcomeKind::Hit | OutcomeKind::Crit | OutcomeKind::Effect => {
            let yes =
                v.extract::<bool>().map_err(|_| PyTypeError::new_err("the value of this kind is True or False"))?;
            Ok(OutcomeValue::Happens(yes))
        }
        OutcomeKind::Damage | OutcomeKind::Turns | OutcomeKind::Hits => {
            let n = int::<u8>(v, "value")?;
            if kind == OutcomeKind::Damage && !(85..=100).contains(&n) {
                return Err(err(format!("a damage roll is 85 to 100 (percent), got {n}")));
            }
            Ok(OutcomeValue::Number(n))
        }
        OutcomeKind::SpeedTie => {
            if v.is_instance_of::<PyString>() {
                return Err(PyTypeError::new_err("the value of a speed_tie is a list of slots, first to act first"));
            }
            let mut order = StackVec::<Position, 4>::new();
            for text in v.extract::<Vec<String>>()? {
                let p = position(&text, slots)?;
                if order.contains(&p) {
                    return Err(err(format!("{text} is in the order twice")));
                }
                order.push(p);
            }
            if order.len() < 2 {
                return Err(err("a speed_tie orders two slots or more".into()));
            }
            Ok(OutcomeValue::Order(order))
        }
    }
}

fn parse(item: &Bound<'_, PyDict>, battle: &Battle) -> PyResult<OutcomeName> {
    let get = |key: &str| -> PyResult<Option<Bound<'_, PyAny>>> { Ok(item.get_item(key)?.filter(|v| !v.is_none())) };
    let text = |key: &str| -> PyResult<Option<String>> { get(key)?.map(|v| v.extract::<String>()).transpose() };
    let format = battle.format();
    let slots = format.active_per_side();
    let wanted = text("kind")?.ok_or_else(|| err("an outcome needs a kind".into()))?;
    let Some(&(kind, _, keys)) = KINDS.iter().find(|k| k.1 == wanted) else {
        let known: Vec<&str> = KINDS.iter().map(|k| k.1).collect();
        return Err(err(format!("unknown kind {wanted:?} (known: {})", known.join(", "))));
    };
    for key in item.keys() {
        let key = key.extract::<String>()?;
        if !keys.contains(&key.as_str()) && !["kind", "value", "nth", "turn"].contains(&key.as_str()) {
            return Err(err(format!("{wanted} has no {key:?} (it has {}, nth, turn and value)", keys.join(", "))));
        }
    }
    let at = |key: &str| -> PyResult<Option<Position>> { text(key)?.map(|t| position(&t, slots)).transpose() };
    let move_id = text("move")?
        .map(|name| format.dex.move_by_name(&name).ok_or_else(|| err(format!("unknown move {name:?}"))))
        .transpose()?;
    let nth = get("nth")?.map(|v| int::<u16>(&v, "nth")).transpose()?;
    let hit = get("hit")?.map(|v| int::<u8>(&v, "hit")).transpose()?;
    if nth == Some(0) || hit == Some(0) {
        return Err(err("nth and hit count from 1".into()));
    }
    let turn = get("turn")?.map(|v| int::<u16>(&v, "turn")).transpose()?.unwrap_or(battle.turn());
    if turn < battle.turn() {
        return Err(err(format!("turn {turn} is over (it is turn {})", battle.turn())));
    }
    let wanted = get("value")?.ok_or_else(|| err("an outcome needs a value".into()))?;
    Ok(OutcomeName {
        kind,
        user: at("user")?,
        target: at("target")?,
        move_id,
        effect: text("effect")?,
        hit,
        nth,
        turn,
        value: value(kind, &wanted, slots)?,
    })
}

pub(crate) fn parse_all(items: &Bound<'_, PyAny>, battle: &Battle) -> PyResult<Vec<OutcomeName>> {
    let mut names = Vec::new();
    for (i, item) in items.try_iter()?.enumerate() {
        let item = item?;
        let dict = item.cast::<PyDict>().map_err(|_| PyTypeError::new_err("an outcome is a dict"))?;
        names.push(parse(dict, battle).map_err(|e| {
            let text = format!("outcome {i}: {}", e.value(item.py()));
            if e.is_instance_of::<PyTypeError>(item.py()) {
                PyTypeError::new_err(text)
            } else {
                PyValueError::new_err(text)
            }
        })?);
    }
    Ok(names)
}

pub(crate) fn name_dict<'py>(py: Python<'py>, name: &OutcomeName, dex: &Dex) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("kind", KINDS.iter().find(|k| k.0 == name.kind).expect("every kind is listed").1)?;
    d.set_item("turn", name.turn)?;
    if let Some(p) = name.user {
        d.set_item("user", slot_name(p))?;
    }
    if let Some(m) = name.move_id {
        d.set_item("move", dex.moves.get(m.0 as usize).map_or("recharge".into(), |m| to_id(m.name)))?;
    }
    if let Some(p) = name.target {
        d.set_item("target", slot_name(p))?;
    }
    if let Some(e) = &name.effect {
        d.set_item("effect", e)?;
    }
    if let Some(h) = name.hit {
        d.set_item("hit", h)?;
    }
    if let Some(n) = name.nth {
        d.set_item("nth", n)?;
    }
    match &name.value {
        OutcomeValue::Happens(yes) => d.set_item("value", yes)?,
        OutcomeValue::Number(n) => d.set_item("value", n)?,
        OutcomeValue::Order(o) => d.set_item("value", o.iter().map(|&p| slot_name(p)).collect::<Vec<_>>())?,
    }
    Ok(d)
}

pub(crate) fn report_dict<'py>(py: Python<'py>, r: &OutcomeReport, dex: &Dex) -> PyResult<Bound<'py, PyDict>> {
    let d = name_dict(py, &r.name, dex)?;
    let status = match r.status {
        OutcomeStatus::Pending => "pending",
        OutcomeStatus::Set => "set",
        OutcomeStatus::Impossible => "impossible",
        OutcomeStatus::Overruled => "overruled",
        OutcomeStatus::NeverCameUp => "never_came_up",
    };
    d.set_item("status", status)?;
    d.set_item("came_up", r.came_up)?;
    d.set_item("times_set", r.set)?;
    d.set_item("why", r.why)?;
    Ok(d)
}
