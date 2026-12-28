//! [`damage_table_from_arrays`]: [`Battle::damage_table`]
//! (crate::Battle::damage_table) for a position given as `arrays()` rows.

use pikapro_data::gen9::abilities as a;
use pikapro_data::{AbilityId, Nature, Stat, Stats};

use crate::format::Format;
use crate::query::{Board, BoardExtra, FIELD_ROW_WIDTH, POKEMON_ROW_WIDTH, SIDE_ROW_WIDTH};
use crate::resolve::damage_table::{DamageEntry, DamageMark, DamageTable};
use crate::resolve::damage_table::{Facts, announce, fill};
use crate::state::{MAX_MOVES, MAX_TEAM, Volatiles};

/// The table of [`Battle::damage_table`](crate::Battle::damage_table) for a
/// position given as `arrays()` slices (`2 * 6 * 52`, `2 * 21`, `12`), as
/// [`Board::from_arrays`] takes them.
///
/// Rows don't show everything. What a result needs and `extra` doesn't say
/// is assumed, and marked [`DamageMark::Approximate`]. A position that can't
/// be is marked [`DamageMark::BadPosition`] throughout.
pub fn damage_table_from_arrays(
    format: &Format,
    pokemon: &[i32],
    sides: &[i32],
    field: &[i32],
    extra: Option<&BoardExtra>,
) -> DamageTable {
    if pokemon.len() != 2 * MAX_TEAM * POKEMON_ROW_WIDTH
        || sides.len() != 2 * SIDE_ROW_WIDTH
        || field.len() != FIELD_ROW_WIDTH
    {
        return BAD;
    }
    let rows = Rows { format, pokemon, sides, field, extra };
    let mut table = DamageTable::NOTHING;
    if rows.fill(&mut table) { table } else { BAD }
}

const BAD: DamageTable = {
    let mut bad = DamageTable::NOTHING;
    let entry = DamageEntry { damage: f32::NAN, hit: f32::NAN, mark: DamageMark::BadPosition };
    bad.entries = [[[[entry; MAX_TEAM]; MAX_MOVES]; MAX_TEAM]; 2];
    bad.speed_marks = [[DamageMark::BadPosition; MAX_TEAM]; 2];
    bad
};

// The columns of a Pokémon's row read here (`pikapro_rl::arrays`).
const SPECIES: usize = 1;
const LEVEL: usize = 3;
const TYPES: usize = 8;
const ABILITY: usize = 12;
const STATS: usize = 14;
const BOOSTS: usize = 19;
const MOVES: usize = 26;
const VOLATILES: usize = 45;
const LAST_MOVE: usize = 50;
const ACTIVE_TURNS: usize = 51;
// Of a side's row.
const TEAM_LEN: usize = 0;
const TOTAL_FAINTED: usize = 3;
const REQUEST: usize = 5;

/// One position as given.
struct Rows<'a> {
    format: &'a Format,
    pokemon: &'a [i32],
    sides: &'a [i32],
    field: &'a [i32],
    extra: Option<&'a BoardExtra>,
}

impl Rows<'_> {
    fn row(&self, side: usize, at: usize) -> &[i32; POKEMON_ROW_WIDTH] {
        self.pokemon[(side * MAX_TEAM + at) * POKEMON_ROW_WIDTH..].first_chunk().expect("checked on entry")
    }

    fn side(&self, side: usize) -> &[i32; SIDE_ROW_WIDTH] {
        self.sides[side * SIDE_ROW_WIDTH..].first_chunk().expect("checked on entry")
    }

    fn team_len(&self, side: usize) -> usize {
        self.side(side)[TEAM_LEN] as usize
    }

    /// False if the position can't be.
    fn fill(&self, table: &mut DamageTable) -> bool {
        if self.has_gaps() {
            return false;
        }
        let known = self.extra.copied().unwrap_or_default();
        let assumed = self.assume(known);
        let Ok(board) = Board::from_arrays(self.format.clone(), self.pokemon, self.sides, self.field, assumed) else {
            return false;
        };
        let mut b = board.into_battle();
        for side in &mut b.state.sides {
            // A benched Pokémon has no volatiles. Coming in, it would lose a
            // move to Mimic's or a forme to Transform's, which rows don't
            // describe.
            let active = side.active;
            for (at, mon) in side.team.iter_mut().enumerate() {
                if active.contains(&Some(at as u8)) {
                    announce(mon);
                } else {
                    mon.volatiles = Volatiles::default();
                }
            }
        }
        let home = b.state;
        fill(&home, b, Some(Facts { extra: &known, mid_turn: self.mid_turn() }), table);
        true
    }

    /// Whether a move follows an empty slot. A battle has no such row, and
    /// the rebuilt one would close the gap, so its answers would be in other
    /// columns than the caller's.
    fn has_gaps(&self) -> bool {
        (0..2).any(|side| {
            (0..self.team_len(side).min(MAX_TEAM)).any(|at| {
                let r = self.row(side, at);
                (1..MAX_MOVES).any(|i| r[MOVES + 4 * i] != -1 && r[MOVES + 4 * (i - 1)] == -1)
            })
        })
    }

    /// Whether a side is asked for a replacement: the turn is not over.
    fn mid_turn(&self) -> bool {
        (0..2).any(|side| self.side(side)[REQUEST] == 3)
    }

    /// Fills in the facts that a result needs, the rows don't show and the
    /// caller didn't give: what they most likely are. `fill` marks what
    /// hangs on them.
    fn assume(&self, mut extra: BoardExtra) -> BoardExtra {
        for side in 0..2 {
            for at in 0..self.team_len(side).min(MAX_TEAM) {
                let row = self.row(side, at);
                let x = &mut extra.pokemon[side][at];
                // False wherever the table takes the fact as known.
                let acted = row[ACTIVE_TURNS] > 1 || row[LAST_MOVE] != -1;
                x.active_move_actions.get_or_insert(acted.into());
                let ability = usize::try_from(row[ABILITY]).map(|i| AbilityId(i as u16));
                match ability {
                    Ok(a::SUPREME_OVERLORD) => {
                        x.supreme_overlord.get_or_insert(self.side(side)[TOTAL_FAINTED].clamp(0, 5) as u8);
                    }
                    Ok(a::SLOW_START) => {
                        x.slow_start.get_or_insert(6i32.saturating_sub(row[ACTIVE_TURNS]).clamp(0, 5) as u8);
                    }
                    Ok(a::PROTEAN | a::LIBERO) => {
                        let own = self.format.dex.species.get(row[SPECIES] as usize).map(|s| s.types);
                        let changed = own.is_some_and(|t| {
                            [t.primary as i32, t.secondary.map_or(-1, |t| t as i32)] != row[TYPES..TYPES + 2]
                        });
                        // Before it acts, another's Soak can have changed
                        // its types, but it has not used its ability.
                        x.protean_used.get_or_insert(acted && changed);
                    }
                    Ok(a::STANCE_CHANGE | a::GULP_MISSILE)
                        if x.evs.is_none() || x.ivs.is_none() || x.nature.is_none() =>
                    {
                        if let Some((evs, nature)) = self.fitting_set(row) {
                            (x.evs, x.ivs, x.nature) = (Some(evs), Some(Stats([31; 6])), Some(nature));
                        }
                    }
                    _ => {}
                }
                let volatiles = volatiles(row);
                if volatiles & (Volatiles::PROTOSYNTHESIS | Volatiles::QUARK_DRIVE) != 0 {
                    // The highest stat now, the first of equals.
                    let stat = |i: &usize| {
                        let stage = row[BOOSTS + i].clamp(-6, 6) as i8;
                        crate::stats::apply_stage(row[STATS + i].clamp(0, u16::MAX.into()) as u16, stage)
                    };
                    let best = (0..5).rev().max_by_key(stat).expect("five stats");
                    x.paradox_stat.get_or_insert(best as u8);
                }
                if volatiles & Volatiles::HELPING_HAND != 0 {
                    x.helping_hand.get_or_insert(1);
                }
            }
        }
        extra
    }

    /// EVs and a nature that, with perfect IVs, give the row's stats: a
    /// neutral nature if one can. A forme change recalculates from them.
    fn fitting_set(&self, row: &[i32; POKEMON_ROW_WIDTH]) -> Option<(Stats<u8>, Nature)> {
        let base = self.format.dex.species.get(usize::try_from(row[SPECIES]).ok()?)?.base_stats;
        let level = u8::try_from(row[LEVEL]).ok()?;
        let fits = |nature: Nature| {
            let mut evs = Stats([0; 6]);
            for (i, stat) in [Stat::Atk, Stat::Def, Stat::SpA, Stat::SpD, Stat::Spe].into_iter().enumerate() {
                evs[stat] = (0..64u8).map(|n| 4 * n).find(|&ev| {
                    i32::from(crate::stats::calc_stat(stat, base[stat], 31, ev, level, nature)) == row[STATS + i]
                })?;
            }
            Some((evs, nature))
        };
        core::iter::once(Nature::Hardy).chain(Nature::ALL).find_map(fits)
    }
}

fn volatiles(row: &[i32; POKEMON_ROW_WIDTH]) -> u128 {
    (0..4).fold(0, |bits, k| bits | u128::from(row[VOLATILES + k] as u32) << (32 * k))
}
