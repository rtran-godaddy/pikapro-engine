//! `Battle.damage_table`, `damage_tables` and `damage_tables_from_arrays`: [`pikapro::DamageTable`]s as
//! numpy arrays.

use numpy::{PyReadonlyArray2, PyReadonlyArray3, PyReadonlyArray4, PyUntypedArrayMethods};
use pikapro::query::{FIELD_ROW_WIDTH, POKEMON_ROW_WIDTH, SIDE_ROW_WIDTH};
use pikapro::state::{MAX_MOVES, MAX_TEAM};
use pikapro::{Battle, DamageTable, damage_table_from_arrays};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyTuple;

use crate::python::{PyBattle, format_arg};
use crate::query::parse_extras;
use crate::rl::array;

/// `(damage and hit, marks, speeds)` of a batch, flat.
type Columns = (Vec<f32>, Vec<u8>, Vec<i32>);

fn columns(tables: impl ExactSizeIterator<Item = DamageTable>) -> Columns {
    let n = tables.len() * 2 * MAX_TEAM;
    let mut values = Vec::with_capacity(n * MAX_MOVES * MAX_TEAM * 2);
    let mut marks = Vec::with_capacity(n * MAX_MOVES * MAX_TEAM);
    let mut speeds = Vec::with_capacity(n);
    for table in tables {
        for e in table.entries.iter().flatten().flatten().flatten() {
            values.extend([e.damage, e.hit]);
            marks.push(e.mark as u8);
        }
        speeds.extend(table.speed.iter().flatten());
    }
    (values, marks, speeds)
}

fn arrays<'py>(py: Python<'py>, (v, m, s): Columns, batch: &[usize]) -> PyResult<Bound<'py, PyTuple>> {
    let shape = |rest: &[usize]| [batch, rest].concat();
    PyTuple::new(
        py,
        [
            array(py, v, shape(&[2, MAX_TEAM, MAX_MOVES, MAX_TEAM, 2]))?,
            array(py, m, shape(&[2, MAX_TEAM, MAX_MOVES, MAX_TEAM]))?,
            array(py, s, shape(&[2, MAX_TEAM]))?,
        ],
    )
}

pub(crate) fn one<'py>(py: Python<'py>, battle: &Battle) -> PyResult<Bound<'py, PyTuple>> {
    arrays(py, columns([battle.damage_table()].into_iter()), &[])
}

/// The damage tables of `n` battles, in one set of arrays:
///
/// - `values`, float32 `(n, 2, 6, 4, 6, 2)`: by the user's side, its team
///   row, its move and the foe's team row, the damage of a hit with the
///   middle roll (92.5%) as a share of the foe's maximum HP (not limited to
///   the HP left), and the chance to hit.
/// - `marks`, uint8 `(n, 2, 6, 4, 6)`: 0 calculated, 1 approximate, 2 not
///   calculated, 3 nothing to calculate. The values are NaN for 2 and 3.
/// - `speeds`, int32 `(n, 2, 6)`: what actions are ordered by, higher first
///   (Trick Room included).
///
/// The battles are only read.
#[pyfunction]
fn damage_tables<'py>(py: Python<'py>, battles: Vec<PyRef<'py, PyBattle>>) -> PyResult<Bound<'py, PyTuple>> {
    let n = battles.len();
    arrays(py, columns(battles.iter().map(|b| b.game.battle.damage_table())), &[n])
}

/// The damage tables of `n` positions given as `Battle.arrays()` rows, which
/// must be C-contiguous int32 batches. Returns `(values, marks, speeds,
/// speed_marks)`: those of `damage_tables`, then uint8 `(n, 2, 6)` marks of
/// the Speeds.
///
/// `extra` gives facts the rows don't show, one dict or `None` per position,
/// as for `query_hits`. What is missing is assumed and marked 1. A position
/// that can't be is marked 4 throughout; the others are not affected.
#[pyfunction]
#[pyo3(signature = (format, pokemon, sides, field, extra=None))]
fn damage_tables_from_arrays<'py>(
    py: Python<'py>,
    format: &str,
    pokemon: PyReadonlyArray4<'py, i32>,
    sides: PyReadonlyArray3<'py, i32>,
    field: PyReadonlyArray2<'py, i32>,
    extra: Option<&Bound<'py, PyAny>>,
) -> PyResult<Bound<'py, PyTuple>> {
    let format = format_arg(format)?;
    let n = pokemon.shape()[0];
    if pokemon.shape() != [n, 2, MAX_TEAM, POKEMON_ROW_WIDTH]
        || sides.shape() != [n, 2, SIDE_ROW_WIDTH]
        || field.shape() != [n, FIELD_ROW_WIDTH]
        || !pokemon.is_c_contiguous()
        || !sides.is_c_contiguous()
        || !field.is_c_contiguous()
    {
        return Err(PyValueError::new_err("expected C-contiguous batches of pokemon, sides and field rows"));
    }
    let extras = match extra.filter(|e| !e.is_none()) {
        Some(extra) => Some(parse_extras(Some(extra), n, false, format.dex, format.active_per_side())?),
        None => None,
    };
    let mut speed_marks = Vec::with_capacity(n * 2 * MAX_TEAM);
    let positions = pokemon
        .as_slice()?
        .chunks_exact(2 * MAX_TEAM * POKEMON_ROW_WIDTH)
        .zip(sides.as_slice()?.chunks_exact(2 * SIDE_ROW_WIDTH))
        .zip(field.as_slice()?.chunks_exact(FIELD_ROW_WIDTH));
    let output = columns(positions.enumerate().map(|(i, ((p, s), f))| {
        let extra = extras.as_ref().map(|e| &e[i]);
        let table = damage_table_from_arrays(&format, p, s, f, extra);
        speed_marks.extend(table.speed_marks.iter().flatten().map(|m| *m as u8));
        table
    }));
    let result = arrays(py, output, &[n])?;
    PyTuple::new(py, result.iter().chain([array(py, speed_marks, vec![n, 2, MAX_TEAM])?]).collect::<Vec<_>>())
}

pub(crate) fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(damage_tables_from_arrays, m)?)?;
    m.add_function(wrap_pyfunction!(damage_tables, m)?)
}
