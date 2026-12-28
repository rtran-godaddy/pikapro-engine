//! [`Battle::damage_table`] in seeded games: it changes nothing, and agrees
//! with `query_hit`, `query_order` and the draws of real turns.
//!
//! `DAMAGE_TABLE_GAMES=n` plays more games, and `DAMAGE_TABLE_REPORT=1`
//! prints every difference.

use std::collections::{BTreeMap, BTreeSet};

use pikapro::data::MoveCategory;
use pikapro::data::gen9::moves as ids;
use pikapro::query::{
    Board, BoardExtra, DeclaredAction, DeclaredActionKind, HitQuery, QueryStatus, query_hit, query_order,
};
use pikapro::{Battle, BattleEvent, BattleOptions, BattleRng, DamageMark, Format, OutcomeKind, OutcomeValue};
use pikapro::{Position, Request, Seed, SideId};
use pikapro_teams::{Mode, TeamGenerator};

fn games(default: u64) -> u64 {
    std::env::var("DAMAGE_TABLE_GAMES").map_or(default, |n| n.parse().unwrap())
}

/// Plays seeded games with random choices, showing `see` each state that
/// asks both sides for a move.
fn play(mode: Mode, games: u64, mut see: impl FnMut(u64, &Battle)) {
    let format = Format::champions_vgc();
    let teams = TeamGenerator::new(&format, mode).unwrap();
    for seed in 0..games {
        let mut rng = BattleRng::new(Seed::fast(seed));
        let pair = [teams.team(2 * seed).unwrap(), teams.team(2 * seed + 1).unwrap()];
        let mut battle = Battle::new(format.clone(), pair, BattleOptions::new(Seed::fast(seed))).unwrap();
        while !battle.is_over() && battle.turn() < 40 {
            see(seed, &battle);
            for side in SideId::BOTH {
                if !battle.is_over() && !battle.legal_actions(side).is_waiting() {
                    let choice = battle.legal_actions(side).sample(&mut rng);
                    battle.submit(side, choice).unwrap();
                }
            }
        }
    }
}

/// What the board does not show, read from the battle.
fn extra(battle: &Battle) -> BoardExtra {
    let mut extra = BoardExtra::default();
    for side in SideId::BOTH {
        let s = battle.state().side(side);
        extra.sides[side.index()].fainted_last_turn = Some(s.fainted_last_turn);
        for (i, m) in s.team.iter().enumerate() {
            let c = &m.volatile_counters;
            let e = &mut extra.pokemon[side.index()][i];
            e.times_attacked = Some(c.times_attacked);
            e.supreme_overlord = Some(c.ability_state.fallen);
            e.disguise_busted = Some(c.ability_state.busted);
            e.protean_used = Some(c.ability_state.type_changed);
            e.choice_lock = Some(Some(c.choice_lock));
            e.original_types = Some(m.base_types);
            e.added_type = Some(c.added_type);
            e.substitute_hp_halves = Some(c.substitute_hp_halves);
            e.unburden = Some(m.volatiles.has(pikapro::state::Volatiles::UNBURDEN));
            e.active_move_actions = Some(m.active_move_actions);
            e.move_last_turn = Some(c.move_last_turn);
            e.paradox_stat = Some(c.paradox_stat);
            e.slow_start = Some(c.ability_state.slow_start);
            e.metronome_move = Some(c.metronome_move);
            e.metronome_count = Some(c.metronome_count);
            e.used_moves = Some(m.record.used_moves);
            e.ate_berry = Some(m.ate_berry);
            (e.evs, e.ivs, e.nature) = (Some(m.evs), Some(m.ivs), Some(m.nature));
        }
    }
    extra.field.echoed_voice =
        Some((battle.state().field.echoed_voice_turns, battle.state().field.echoed_voice_multiplier));
    extra.field.last_successful_move = Some(battle.state().field.last_successful_move);
    extra
}

/// The battle's every field, its random stream, log and caches included.
#[test]
fn reads_the_battle_without_changing_it() {
    for mode in Mode::ALL {
        play(mode, games(40), |seed, battle| {
            let before = format!("{battle:?}");
            let table = battle.damage_table();
            assert_eq!(before, format!("{battle:?}"), "seed {seed}");
            let again = battle.clone().damage_table();
            assert_eq!(format!("{table:?}"), format!("{again:?}"));
        });
    }
}

/// A game played with a table taken before every choice is the game played
/// without: same draws, same log.
#[test]
fn games_replay_the_same_with_it() {
    let log = |with: bool| {
        let mut logs = Vec::new();
        play(Mode::Sets, games(40), |_, battle| {
            if with {
                std::hint::black_box(battle.damage_table());
            }
            logs.push(format!("{:?} {:?}", battle.events().len(), battle.events().last()));
        });
        logs
    };
    assert_eq!(log(false), log(true));
}

#[test]
fn speed_is_that_of_query_order() {
    let mut compared = 0;
    for mode in Mode::ALL {
        play(mode, games(40), |seed, battle| {
            if SideId::BOTH.iter().any(|&s| battle.request(s) != Request::Move) {
                return;
            }
            let table = battle.damage_table();
            let board = Board::from_state(battle.format().clone(), *battle.state(), extra(battle)).unwrap();
            for (side, slot) in SideId::BOTH.into_iter().flat_map(|s| [(s, 0u8), (s, 1)]) {
                let user = Position::new(side, slot);
                let Some(mon) = battle.state().at(user) else { continue };
                let kind = DeclaredActionKind::Move { move_id: mon.moves[0].id, target: None, gimmick: None };
                let order = query_order(&board, &[DeclaredAction { user, kind }]);
                if order.status == QueryStatus::Ok {
                    let got = table.speed[side.index()][slot as usize];
                    assert_eq!(got, order.actions.last().unwrap().speed, "seed {seed} {user:?}");
                    compared += 1;
                }
            }
        });
    }
    println!("{compared} speeds");
    assert!(compared > 500);
}

#[test]
fn damage_is_the_mean_of_query_hit() {
    let report = std::env::var("DAMAGE_TABLE_REPORT").is_ok();
    // Per mark: hits, the sum and the largest of the differences (shares of
    // maximum HP), relative differences.
    let mut within = [(0usize, 0f64, 0f64, 0f64, 0f64); 2];
    let mut wrong = BTreeMap::<String, usize>::new();
    let mut other = BTreeMap::<String, usize>::new();
    // The moves and abilities of the calculated hits that do damage, and how
    // many of those hits there are.
    let (mut moves, mut abilities, mut damaging) = (BTreeSet::new(), BTreeSet::new(), 0);
    for mode in Mode::ALL {
        play(mode, games(40), |seed, battle| {
            if SideId::BOTH.iter().any(|&s| battle.request(s) != Request::Move) {
                return;
            }
            let dex = battle.format().dex;
            let table = battle.damage_table();
            let board = Board::from_state(battle.format().clone(), *battle.state(), extra(battle)).unwrap();
            for (side, slot, foe) in SideId::BOTH.into_iter().flat_map(|s| (0..4u8).map(move |i| (s, i / 2, i % 2))) {
                let (user, target) = (Position::new(side, slot), Position::new(side.foe(), foe));
                let (Some(u), Some(t)) = (battle.state().at(user), battle.state().at(target)) else { continue };
                for (m, known) in u.moves.iter().enumerate() {
                    let data = dex.move_(known.id);
                    let got = table.entries[side.index()][slot as usize][m][foe as usize];
                    if data.category == MoveCategory::Status {
                        assert_eq!(got.mark, DamageMark::Nothing);
                        continue;
                    }
                    if got.mark == DamageMark::NotCalculated {
                        *other.entry(format!("not calculated: {}", data.name)).or_default() += 1;
                        continue;
                    }
                    if data.target == pikapro::data::MoveTarget::RandomNormal && known.id != ids::STRUGGLE {
                        *other.entry("random target".into()).or_default() += 1;
                    }
                    let hit = query_hit(
                        &board,
                        &HitQuery { user, move_id: known.id, target, crit: false, declared_actions: vec![] },
                    );
                    let want = match hit.status {
                        QueryStatus::Ok => hit.damage.iter().sum::<u32>() as f64 / 16.0,
                        QueryStatus::NoEffect => 0.0,
                        QueryStatus::Stopped
                            if matches!(hit.reason, "psychic_terrain" | "priority_blocked" | "fake_out") =>
                        {
                            0.0
                        }
                        _ => {
                            *other.entry(format!("{:?}: {}", hit.status, hit.reason)).or_default() += 1;
                            continue;
                        }
                    };
                    // Sturdy or a Focus Sash, which `query_hit` counts and the
                    // table, not limited to the HP left, does not.
                    if t.hp == t.max_hp() && hit.damage.contains(&(u32::from(t.hp) - 1)) {
                        *other.entry("survives with 1 HP".into()).or_default() += 1;
                        continue;
                    }
                    let max_hp = f64::from(t.max_hp());
                    let off = f64::from(got.damage) - want / max_hp;
                    let relative = if want > 0.0 { (off * max_hp / want).abs() } else { 0.0 };
                    let w = &mut within[got.mark as usize];
                    // One point of damage, or 3%, is the middle roll's own error.
                    if off.abs() * max_hp > 1.01 + 0.03 * want {
                        let key = format!(
                            "{:?} {} [{}/{}] on [{}/{}] {}",
                            got.mark,
                            data.name,
                            dex.ability(u.ability).name,
                            u.item.map_or("-", |i| dex.item(i).name),
                            dex.ability(t.ability).name,
                            t.item.map_or("-", |i| dex.item(i).name),
                            hit.reason,
                        );
                        if report {
                            println!(
                                "seed {seed} turn {} {key}: {:.1} for {want:.1}",
                                battle.turn(),
                                f64::from(got.damage) * max_hp
                            );
                        }
                        *wrong.entry(key).or_default() += 1;
                        continue;
                    }
                    if got.mark == DamageMark::Calculated && want > 0.0 {
                        damaging += 1;
                        moves.insert(data.name);
                        abilities.extend([u, t].map(|m| dex.ability(m.ability).name));
                    }
                    w.0 += 1;
                    w.1 += off.abs();
                    w.2 = w.2.max(off.abs());
                    w.3 += off;
                    w.4 = w.4.max(if want >= 20.0 { relative } else { 0.0 });
                }
            }
        });
    }
    println!(
        "against the exact mean of 16 rolls (hits, mean |diff|, max |diff|, bias, max relative for 20+ damage), shares of max HP:"
    );
    for (name, (n, sum, max, bias, rel)) in ["calculated", "approximate"].iter().zip(within) {
        let n1 = n.max(1) as f64;
        println!("  {name}: {n} {:.5} {max:.5} {:+.5} {rel:.4}", sum / n1, bias / n1);
    }
    for (k, n) in &wrong {
        println!("  differs {n}: {k}");
    }
    for (k, n) in &other {
        println!("  not compared {n}: {k}");
    }
    println!("  {damaging} damaging, by {} moves, with {} abilities", moves.len(), abilities.len());
    let calculated: Vec<_> = wrong.keys().filter(|k| k.starts_with("Calculated")).collect();
    assert!(calculated.is_empty(), "further from the mean than rounding explains: {calculated:#?}");
    assert!(within[0].0 > 6000 && damaging > 4000, "too few hits: {} and {damaging}", within[0].0);
    assert!(moves.len() > 150 && abilities.len() > 120, "too few kinds of hits");
}

/// A benched Pokémon's entries are those of `query_hit` with it in the slot
/// the table puts it in.
#[test]
fn benched_damage_is_that_of_query_hit_in_the_entry_slot() {
    let (mut compared, mut wrong) = (0, BTreeSet::new());
    for mode in Mode::ALL {
        play(mode, games(20), |seed, battle| {
            if SideId::BOTH.iter().any(|&s| battle.request(s) != Request::Move) {
                return;
            }
            let dex = battle.format().dex;
            let table = battle.damage_table();
            for side in SideId::BOTH {
                let s = battle.state().side(side);
                let slot = (0..2).find(|&i| s.active[i].is_none()).unwrap_or(0);
                for at in (0..s.team.len()).filter(|&at| !s.is_active(at as u8) && !s.team[at].is_fainted()) {
                    if s.active[slot].is_none() {
                        continue;
                    }
                    let mut state = *battle.state();
                    state.side_mut(side).team.swap(slot, at);
                    // The facts go with their Pokémon.
                    let mut facts = extra(battle);
                    facts.pokemon[side.index()].swap(slot, at);
                    // As on switching in: Protean is ready again and an
                    // Unnerve has been announced.
                    let entering = &mut state.side_mut(side).team[slot];
                    entering.volatile_counters.ability_state.type_changed = false;
                    entering.volatile_counters.ability_state.unnerved = matches!(
                        dex.ability(entering.ability).name,
                        "Unnerve" | "As One (Glastrier)" | "As One (Spectrier)"
                    );
                    facts.pokemon[side.index()][slot].protean_used = Some(false);
                    let board = Board::from_state(battle.format().clone(), state, facts).unwrap();
                    let user = Position::new(side, slot as u8);
                    for (m, known) in s.team[at].moves.iter().enumerate() {
                        for foe in 0..2u8 {
                            let target = Position::new(side.foe(), foe);
                            let got = table.entries[side.index()][at][m][foe as usize];
                            let Some(t) = battle.state().at(target) else { continue };
                            if got.mark != DamageMark::Calculated {
                                continue;
                            }
                            let query =
                                HitQuery { user, move_id: known.id, target, crit: false, declared_actions: vec![] };
                            let hit = query_hit(&board, &query);
                            if hit.status != QueryStatus::Ok {
                                continue;
                            }
                            // Sturdy or a Focus Sash.
                            if t.hp == t.max_hp() && hit.damage.contains(&(u32::from(t.hp) - 1)) {
                                continue;
                            }
                            let want = hit.damage.iter().sum::<u32>() as f64 / 16.0;
                            let have = f64::from(got.damage) * f64::from(t.max_hp());
                            compared += 1;
                            if (have - want).abs() > 1.01 + 0.03 * want {
                                wrong.insert(format!(
                                    "seed {seed} turn {} {}: {have:.1} for {want:.1}",
                                    battle.turn(),
                                    dex.move_(known.id).name
                                ));
                            }
                        }
                    }
                }
            }
        });
    }
    println!("{compared} benched hits compared");
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(compared > 2000, "too few hits: {compared}");
}

/// Hit chances against the draws of real turns: many copies of a position
/// play the turn, each with its own random stream, and the first move's
/// accuracy draws (nothing has changed the position yet) are counted.
#[test]
fn hit_is_how_often_moves_hit() {
    // By predicted chance in percent: draws, hits.
    let mut seen = BTreeMap::<u32, (u32, u32)>::new();
    let (mut moves, mut changed) = (BTreeSet::new(), BTreeSet::new());
    let mut wrong = BTreeSet::new();
    for mode in Mode::ALL {
        play(mode, games(40), |seed, battle| {
            if SideId::BOTH.iter().any(|&s| battle.request(s) != Request::Move) {
                return;
            }
            let table = battle.damage_table();
            let dex = battle.format().dex;
            let mut rng = BattleRng::new(Seed::fast(1000 * seed + u64::from(battle.turn())));
            for k in 0..100 {
                let mut copy = battle.fork(Seed::fast(u64::from(rng.random(u32::MAX)) + k));
                copy.record_outcomes(true);
                let (turn, before) = (copy.turn(), copy.events().len());
                for side in SideId::BOTH {
                    let choice = copy.legal_actions(side).sample(&mut rng);
                    copy.submit(side, choice).unwrap();
                }
                // What comes before the first move may change its chance.
                let events = copy.events()[before..].iter();
                let first = events.map_while(|e| match e {
                    BattleEvent::Move { user, move_id, from: None, .. } => Some(Some((user.pos, *move_id))),
                    BattleEvent::Blank | BattleEvent::Timestamp => Some(None),
                    _ => None,
                });
                let Some((user, move_id)) = first.flatten().next() else { continue };
                let mon = battle.state().at(user).expect("it moved");
                let Some(m) = mon.moves.iter().position(|m| m.id == move_id) else { continue };
                let row = &table.entries[user.side.index()][user.slot as usize][m];
                // A move that hits twice draws once more: only its first hit.
                let mut hits: Vec<_> = copy.recorded_outcomes();
                hits.retain(|o| o.kind == OutcomeKind::Hit && o.turn == turn && o.nth == Some(1));
                hits.retain(|o| o.user == Some(user) && o.move_id == Some(move_id) && o.hit == Some(1));
                for hit in hits {
                    let target = hit.target.expect("a hit has a target");
                    let entry = row[target.slot as usize];
                    if target.side == user.side || entry.mark != DamageMark::Calculated {
                        continue;
                    }
                    let percent = (entry.hit * 100.0).round() as u32;
                    let landed = hit.value == OutcomeValue::Happens(true);
                    if percent == 0 || percent == 100 && !landed {
                        wrong
                            .insert(format!("seed {seed} turn {turn} {} {percent}% {landed}", dex.move_(move_id).name));
                    }
                    let n = seen.entry(percent).or_default();
                    *n = (n.0 + 1, n.1 + u32::from(landed));
                    moves.insert(move_id.0);
                    if dex.move_(move_id).accuracy.map_or(100, u32::from) != percent {
                        changed.insert((move_id.0, percent));
                    }
                }
            }
        });
    }
    let (mut draws, mut uncertain, mut off, mut variance) = (0, 0, 0.0, 0.0);
    for (&percent, &(n, hits)) in &seen {
        let p = f64::from(percent) / 100.0;
        let (mean, var) = (f64::from(n) * p, f64::from(n) * p * (1.0 - p));
        println!("  {percent}%: {hits} of {n}, {:+.1} sigma", (f64::from(hits) - mean) / var.sqrt().max(1e-9));
        draws += n;
        uncertain += if percent < 100 { n } else { 0 };
        off += f64::from(hits) - mean;
        variance += var;
        // Fixed seeds, so this either always holds or never.
        assert!((f64::from(hits) - mean).abs() <= 4.0 * var.sqrt() + 1e-9, "{percent}%: {hits} hits of {n}");
    }
    println!(
        "{draws} draws, {uncertain} uncertain, {} moves, {} changed chances, {:+.1} sigma overall",
        moves.len(),
        changed.len(),
        off / variance.sqrt()
    );
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(off.abs() <= 4.0 * variance.sqrt());
    assert!(draws > 5000 && uncertain > 1000 && moves.len() > 150 && changed.len() > 10, "too few draws");
}
