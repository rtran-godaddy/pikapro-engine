//! `damage_table_from_arrays` against the battle its rows came from, in
//! seeded games, and on positions changed at random.
//!
//! `DAMAGE_TABLE_GAMES=n` plays more games, from seed `DAMAGE_TABLE_FROM`.

use pikapro::data::gen9::{abilities as a, items as i, moves as m, species as s};
use pikapro::data::{MoveId, SpeciesId, Type, TypeSet};
use pikapro::{Battle, BattleOptions, BattleRng, DamageEntry, DamageMark, DamageTable, Format, PokemonSet, Seed};
use pikapro::{Choice, SideId, SlotAction, Target, Team, damage_table_from_arrays, query::BoardExtra};
use pikapro_rl::arrays::{FIELD_COLUMNS, POKEMON_COLUMNS, SIDE_COLUMNS, fill};
use pikapro_teams::{Mode, TeamGenerator};

const P: usize = POKEMON_COLUMNS.len();
const S: usize = SIDE_COLUMNS.len();
const F: usize = FIELD_COLUMNS.len();

fn games(default: u64) -> std::ops::Range<u64> {
    let read = |name: &str, default| std::env::var(name).map_or(default, |n| n.parse().unwrap());
    let from = read("DAMAGE_TABLE_FROM", 0);
    from..from + read("DAMAGE_TABLE_GAMES", default)
}

#[derive(Clone)]
struct Rows {
    pokemon: Vec<i32>,
    sides: Vec<i32>,
    field: Vec<i32>,
}

impl Rows {
    fn of(battle: &Battle) -> Rows {
        let mut rows = Rows { pokemon: vec![0; 12 * P], sides: vec![0; 2 * S], field: vec![0; F] };
        fill(battle, &mut rows.pokemon, &mut rows.sides, &mut rows.field);
        rows
    }

    fn table(&self, format: &Format, extra: Option<&BoardExtra>) -> DamageTable {
        damage_table_from_arrays(format, &self.pokemon, &self.sides, &self.field, extra)
    }
}

fn formats() -> [(Format, Mode); 3] {
    [
        (Format::champions_vgc(), Mode::Sets),
        (Format::gen9_doubles(), Mode::Sets),
        (Format::gen9_doubles(), Mode::Uniform),
    ]
}

fn play(format: &Format, mode: Mode, seed: u64, mut see: impl FnMut(&Battle, &mut BattleRng)) {
    let teams = TeamGenerator::new(format, mode).unwrap();
    let mut rng = BattleRng::new(Seed::fast(seed));
    let pair = [teams.team(2 * seed).unwrap(), teams.team(2 * seed + 1).unwrap()];
    let mut battle = Battle::new(format.clone(), pair, BattleOptions::new(Seed::fast(seed))).unwrap();
    while !battle.is_over() && battle.turn() < 25 {
        see(&battle, &mut rng);
        for side in SideId::BOTH {
            if !battle.is_over() && !battle.legal_actions(side).is_waiting() {
                let choice = battle.legal_actions(side).sample(&mut rng);
                battle.submit(side, choice).unwrap();
            }
        }
    }
}

/// The first difference, bit for bit: NaN is equal to itself here.
fn difference(a: &DamageTable, b: &DamageTable) -> Option<String> {
    for n in 0..2 * 6 * 4 * 6 {
        let (side, at, i, foe) = (n / 144, n / 24 % 6, n / 6 % 4, n % 6);
        let (x, y) = (a.entries[side][at][i][foe], b.entries[side][at][i][foe]);
        if (x.damage.to_bits(), x.hit.to_bits(), x.mark) != (y.damage.to_bits(), y.hit.to_bits(), y.mark) {
            return Some(format!("side {side} row {at} move {i} on {foe}: {x:?}, {y:?}"));
        }
    }
    let speeds = |t: &DamageTable| (t.speed, t.speed_marks);
    (speeds(a) != speeds(b)).then(|| format!("Speeds {:?}, {:?}", speeds(a), speeds(b)))
}

/// Whatever the rows don't show is marked: an entry that the arrays call
/// calculated is, bit for bit, that of the battle.
#[test]
fn rows_give_the_battles_table_or_a_mark() {
    let (mut calculated, mut guessed) = (0, 0);
    let mut wrong = Vec::new();
    for (format, mode) in formats() {
        for seed in games(25) {
            play(&format, mode, seed, |battle, _| {
                let want = battle.damage_table();
                let got = Rows::of(battle).table(&format, None);
                for side in 0..2 {
                    for at in 0..6 {
                        let context = || {
                            let mon = battle.state().sides[side].team.get(at);
                            format!(
                                "{} {mode:?} seed {seed} turn {} side {side} row {at} {:?}",
                                format.id,
                                battle.turn(),
                                mon.map(|m| (format.dex.species(m.species).name, format.dex.ability(m.ability).name))
                            )
                        };
                        if got.speed_marks[side][at] == DamageMark::Approximate {
                            guessed += 1;
                        } else {
                            assert_eq!(got.speed[side][at], want.speed[side][at], "{}", context());
                            assert_eq!(got.speed_marks[side][at], want.speed_marks[side][at], "{}", context());
                        }
                        for (i, foe) in (0..24).map(|n| (n / 6, n % 6)) {
                            let (g, w) = (got.entries[side][at][i][foe], want.entries[side][at][i][foe]);
                            if g.mark == DamageMark::Approximate {
                                assert!(matches!(w.mark, DamageMark::Calculated | DamageMark::Approximate));
                                guessed += usize::from(w.mark == DamageMark::Calculated);
                                continue;
                            }
                            let bits = |e: DamageEntry| (e.damage.to_bits(), e.hit.to_bits(), e.mark);
                            if bits(g) != bits(w) {
                                let moves = &battle.state().sides[side].team[at].moves;
                                let name = moves.get(i).map(|m| format.dex.move_(m.id).name);
                                wrong.push(format!("{} {name:?} on {foe}: {g:?}, not {w:?}", context()));
                            }
                            calculated += usize::from(g.mark == DamageMark::Calculated);
                        }
                    }
                }
            });
        }
    }
    println!("{calculated} calculated entries agree, {guessed} are marked for a missing fact");
    assert!(wrong.is_empty(), "{} wrong, as {:#?}", wrong.len(), &wrong[..wrong.len().min(12)]);
    assert!(calculated > 10_000);
}

fn column(name: &str) -> usize {
    POKEMON_COLUMNS.iter().position(|c| *c == name).unwrap()
}

/// Changes one thing of a position, mostly to something that can be.
fn change(rows: &mut Rows, format: &Format, rng: &mut BattleRng, junk: bool) -> String {
    let mut pick = |n: usize| rng.random(n as u32) as usize;
    if junk {
        let v = [-1, -2, 7, 256, 70_000, i32::MAX, i32::MIN][pick(7)];
        let (values, name) = match pick(4) {
            0 => (&mut rows.sides, "sides"),
            1 => (&mut rows.field, "field"),
            _ => (&mut rows.pokemon, "pokemon"),
        };
        let at = pick(values.len());
        values[at] = v;
        return format!("{name}[{at}] = {v}");
    }
    let dex = format.dex;
    let mon = pick(12);
    let max_hp = rows.pokemon[mon * P + column("max_hp")].max(1) as usize;
    let (name, v) = match pick(20) {
        0..3 => ("hp", 1 + pick(max_hp)),
        3 => ("hp", max_hp),
        4 => ("max_hp", max_hp + pick(5)),
        5 => ("status", pick(7)),
        6 => ("status_counter", pick(4)),
        7 => ("ability", pick(dex.abilities.len())),
        8 => ("item", pick(dex.items.len())),
        9 => (["type1", "type2"][pick(2)], pick(18)),
        10 => (["atk", "def", "spa", "spd", "spe"][pick(5)], 40 + pick(160)),
        11 | 12 => {
            let stage = 1 + pick(5);
            let at = column("boost_atk") + pick(7);
            rows.pokemon[mon * P + at] = stage as i32 - 3;
            return format!("{mon} {} = {stage} - 3", POKEMON_COLUMNS[at]);
        }
        13 => (["move1", "move2", "move3", "move4"][pick(4)], pick(dex.moves.len())),
        14 => (["move1_pp", "move2_disabled", "last_move", "gender"][pick(4)], pick(2)),
        15 => ("active_turns", pick(8)),
        16 => {
            let bit = pick(128);
            rows.pokemon[mon * P + column("volatiles0") + bit / 32] ^= 1 << (bit % 32);
            return format!("{mon} volatile {bit}");
        }
        17 => {
            let at = pick(2) * S + 6 + pick(S - 6);
            rows.sides[at] = pick(3) as i32;
            return format!("sides[{at}] = {}", rows.sides[at]);
        }
        18 => {
            let at = pick(2) * S + 3;
            rows.sides[at] = pick(4) as i32;
            return format!("total_fainted[{at}] = {}", rows.sides[at]);
        }
        _ => {
            let at = 1 + pick(9);
            rows.field[at] = pick(4) as i32;
            return format!("field[{at}] = {}", rows.field[at]);
        }
    };
    rows.pokemon[mon * P + column(name)] = v as i32;
    format!("{mon} {name} = {v}")
}

/// Positions a few changes away from real ones, possible or not, are
/// answered, the same each time.
#[test]
fn changed_positions_are_answered() {
    let (mut compared, mut bad) = (0, 0);
    for (format, mode) in formats() {
        for seed in games(25) {
            play(&format, mode, seed, |battle, rng| {
                let start = Rows::of(battle);
                for branch in 0..3 {
                    let mut rows = start.clone();
                    let mut history = Vec::new();
                    for step in 0..6 {
                        let table = rows.table(&format, None);
                        if let Some(what) = difference(&table, &rows.table(&format, None)) {
                            panic!("{} {mode:?} seed {seed} after {history:?}: {what}", format.id);
                        }
                        compared += 1;
                        bad += usize::from(table.speed_marks[0][0] == DamageMark::BadPosition);
                        history.push(change(&mut rows, &format, rng, branch == 2 && step % 2 == 0));
                    }
                }
            });
        }
    }
    println!("{compared} positions, {bad} of them impossible");
    assert!(compared > 5000 && bad > 100);
}

/// A Pokémon of `species` with `moves` and an ability that does nothing here.
fn inert(species: SpeciesId, moves: &[MoveId]) -> PokemonSet {
    PokemonSet::new(species).with_level(50).with_ability(a::HONEY_GATHER).with_moves(moves)
}

fn doubles() -> (Format, Battle) {
    let format = Format::gen9_doubles();
    let team = || Team::new(vec![inert(s::ANNIHILAPE, &[m::RAGE_FIST, m::TACKLE]), inert(s::SNORLAX, &[m::TACKLE])]);
    let battle = Battle::new(format.clone(), [team(), team()], BattleOptions::new(Seed::fast(1))).unwrap();
    (format, battle)
}

/// Rows of no position at all are marked so, and nothing is made of them.
#[test]
fn impossible_rows_are_bad_throughout() {
    let (format, battle) = doubles();
    let start = Rows::of(&battle);
    assert_ne!(start.table(&format, None).speed_marks[0][0], DamageMark::BadPosition);
    let bad = |what: &str, change: &dyn Fn(&mut Rows)| {
        let mut rows = start.clone();
        change(&mut rows);
        let table = rows.table(&format, None);
        let mut marks = table.entries.iter().flatten().flatten().flatten();
        assert!(marks.all(|e| e.mark == DamageMark::BadPosition && e.damage.is_nan()), "{what}");
        assert!(table.speed_marks.iter().flatten().all(|&mark| mark == DamageMark::BadPosition), "{what}");
        assert_eq!(table.speed, [[0; 6]; 2], "{what}");
    };
    let side = |name: &str| SIDE_COLUMNS.iter().position(|c| *c == name).unwrap();
    let field = |name: &str| FIELD_COLUMNS.iter().position(|c| *c == name).unwrap();
    // The first active position is column 1 of a side's row.
    for index in [-2, 1, 5, 6, i32::MAX] {
        bad(&format!("active index {index}"), &|rows| rows.sides[1] = index);
    }
    for name in ["weather_turns", "terrain_turns", "trick_room_turns", "gravity_turns"] {
        bad(name, &|rows| rows.field[field(name)] = -1);
    }
    bad("a side condition's turns", &|rows| rows.sides[side("reflect")] = -1);
    // A move after an empty slot would move up a column if the rows were read
    // without it.
    bad("a gap in the moves", &|rows| rows.pokemon[column("move1")] = -1);
    bad("short rows", &|rows| {
        rows.pokemon.pop();
    });
}

/// Rage Fist hangs on the hits its user has taken, which rows don't show.
#[test]
fn a_fact_that_was_not_given_is_marked() {
    let (format, battle) = doubles();
    let rows = Rows::of(&battle);
    let entry = |table: &DamageTable, slot: usize| table.entries[0][0][slot][1];
    let without = rows.table(&format, None);
    assert_eq!(entry(&without, 0).mark, DamageMark::Approximate);
    assert_eq!(entry(&without, 1).mark, DamageMark::Calculated);
    let mut extra = BoardExtra::default();
    extra.pokemon[0][0].times_attacked = Some(0);
    let with = rows.table(&format, Some(&extra));
    assert_eq!(entry(&with, 0), entry(&battle.damage_table(), 0));
}

/// Gen 9 doubles with `user` and two bystanders against `foe` and two.
fn set_position(user: PokemonSet, ally: PokemonSet, foe: PokemonSet) -> (Format, Battle) {
    let format = Format::gen9_doubles();
    let team = |first: PokemonSet, second: PokemonSet| Team::new(vec![first, second, inert(s::SNORLAX, &[m::SPLASH])]);
    let teams = [team(user, ally), team(foe, inert(s::SNORLAX, &[m::SPLASH]))];
    let battle = Battle::new(format.clone(), teams, BattleOptions::new(Seed::fast(1))).unwrap();
    (format, battle)
}

/// Move `index`, at `target`.
fn at(index: u8, target: Option<Target>) -> SlotAction {
    SlotAction::Move { index, target, gimmick: None }
}

fn turn(battle: &mut Battle, p1: [SlotAction; 2], p2: [SlotAction; 2]) {
    battle.submit(SideId::P1, Choice::doubles(p1[0], p1[1])).unwrap();
    battle.submit(SideId::P2, Choice::doubles(p2[0], p2[1])).unwrap();
}

/// The entry of P1's first Pokémon's first move against P2's first.
fn first(table: &DamageTable) -> DamageEntry {
    table.entries[0][0][0][0]
}

#[test]
fn a_dragon_cheer_is_marked() {
    let (format, mut battle) = set_position(
        inert(s::GARCHOMP, &[m::STONE_EDGE, m::SPLASH]),
        inert(s::DRAGONITE, &[m::DRAGON_CHEER, m::SPLASH]),
        inert(s::SNORLAX, &[m::SPLASH]),
    );
    turn(&mut battle, [at(1, None), at(0, Some(Target::Ally(0)))], [at(0, None), at(0, None)]);
    let (rows, battles) = (Rows::of(&battle).table(&format, None), battle.damage_table());
    // A certain crit in the battle, which the rows can't tell.
    assert!(first(&battles).damage > first(&rows).damage);
    assert_eq!(first(&rows).mark, DamageMark::Approximate);
}

#[test]
fn a_metronome_streak_needs_how_the_last_move_went() {
    let (format, mut battle) = set_position(
        inert(s::PIKACHU, &[m::TACKLE]).with_item(i::METRONOME),
        inert(s::SNORLAX, &[m::SPLASH]),
        inert(s::SNORLAX, &[m::SPLASH]),
    );
    turn(&mut battle, [at(0, Some(Target::Foe(0))), at(0, None)], [at(0, None), at(0, None)]);
    let rows = Rows::of(&battle);
    let counters = battle.state().sides[0].team[0].volatile_counters;
    let mut extra = BoardExtra::default();
    extra.pokemon[0][0].metronome_count = Some(counters.metronome_count);
    extra.pokemon[0][0].metronome_move = Some(counters.metronome_move);
    assert_eq!(first(&rows.table(&format, Some(&extra))).mark, DamageMark::Approximate);
    extra.pokemon[0][0].move_last_turn = Some(counters.move_last_turn);
    assert_eq!(first(&rows.table(&format, Some(&extra))), first(&battle.damage_table()));
}

/// A Libero that another has made a Water type before it acted still turns
/// the type of its move.
#[test]
fn a_soaked_libero_that_has_not_acted_is_known() {
    let format = Format::gen9_doubles();
    let p1 = vec![
        inert(s::SNORLAX, &[m::SPLASH]),
        inert(s::SNORLAX, &[m::SPLASH]),
        PokemonSet::new(s::CINDERACE).with_level(50).with_ability(a::LIBERO).with_moves(&[m::TACKLE]),
    ];
    let p2 = vec![inert(s::SNORLAX, &[m::SOAK, m::SPLASH]), inert(s::SNORLAX, &[m::SPLASH])];
    let teams = [Team::new(p1), Team::new(p2)];
    let mut battle = Battle::new(format.clone(), teams, BattleOptions::new(Seed::fast(1))).unwrap();
    turn(&mut battle, [SlotAction::Switch(2), at(0, None)], [at(0, Some(Target::Foe(0))), at(0, None)]);
    let libero = &battle.state().sides[0].team[0];
    assert_eq!(libero.types, TypeSet::mono(Type::Water));
    let got = first(&Rows::of(&battle).table(&format, None));
    assert_eq!(got.mark, DamageMark::Calculated);
    assert_eq!(got, first(&battle.damage_table()));
}

/// Fake Out hangs on whether its user has acted: a move in the row, even one
/// used on the turn it came in, leaves that open.
#[test]
fn a_move_used_since_coming_in_marks_fake_out() {
    let (format, battle) = set_position(
        inert(s::PIKACHU, &[m::FAKE_OUT]),
        inert(s::SNORLAX, &[m::SPLASH]),
        inert(s::SNORLAX, &[m::SPLASH]),
    );
    let start = Rows::of(&battle);
    let got = first(&start.table(&format, None));
    assert_eq!(got, first(&battle.damage_table()));
    assert_eq!(got.mark, DamageMark::Calculated);
    // Within a turn and between turns, with no turn yet spent in play.
    for (request, active_turns) in [(3, 0), (1, 1)] {
        let mut rows = start.clone();
        for side in 0..2 {
            rows.sides[side * S + SIDE_COLUMNS.iter().position(|c| *c == "request").unwrap()] = request;
        }
        rows.pokemon[column("active_turns")] = active_turns;
        rows.pokemon[column("last_move")] = i32::from(m::FAKE_OUT.0);
        assert_eq!(first(&rows.table(&format, None)).mark, DamageMark::Approximate, "request {request}");
    }
}
