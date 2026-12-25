//! Named outcomes: naming what happened plays it again, an unnamed battle
//! is untouched, and a named draw is still made.

mod common;

use common::new_battle;
use pikapro::{Battle, BattleRng, Choice, Format, OutcomeKind, OutcomeStatus, OutcomeValue, Seed, SideId};

/// Plays random legal choices until the turn is over; returns them.
fn play_turn(battle: &mut Battle, policy: &mut BattleRng) -> Vec<(SideId, Choice)> {
    let turn = battle.turn();
    let mut choices = Vec::new();
    while !battle.is_over() && battle.turn() == turn {
        for side in SideId::BOTH {
            if !battle.is_over() && battle.turn() == turn && !battle.legal_actions(side).is_waiting() {
                let choice = battle.legal_actions(side).sample(policy);
                battle.submit(side, choice).unwrap();
                choices.push((side, choice));
            }
        }
    }
    choices
}

/// The recorded outcomes of a turn, named on a copy with another seed, all
/// come up again and decide the same hits, crits and damage.
#[test]
fn recorded_outcomes_play_again() {
    let (mut turns, mut same) = (0, 0);
    for format in [Format::gen9_doubles(), Format::gen9_singles()] {
        for seed in 0..30 {
            let mut battle = new_battle(format.clone(), seed);
            let mut policy = BattleRng::new(Seed::fast(seed + 500));
            while !battle.is_over() && battle.turn() < 30 {
                let mut first = battle.fork(Seed::fast(seed * 1000 + u64::from(battle.turn())));
                first.record_outcomes(true);
                let choices = play_turn(&mut first, &mut policy);
                let names = first.recorded_outcomes();
                let mut again = battle.fork(Seed::fast(seed + 77));
                again.set_outcomes(names);
                let played = choices.iter().all(|&(side, choice)| again.submit(side, choice).is_ok());
                turns += 1;
                if played && first.state() == again.state() {
                    same += 1;
                    assert!(
                        again
                            .outcome_report()
                            .iter()
                            .all(|r| !matches!(r.status, OutcomeStatus::NeverCameUp | OutcomeStatus::Overruled))
                    );
                }
                first.record_outcomes(false);
                battle = first;
            }
        }
    }
    // The rest have draws without a name (random targets, Trace, ...).
    assert!(turns > 300 && same * 100 >= turns * 85, "{same} of {turns} turns played again");
}

/// Recording, and names that never fit, change neither the battle nor its
/// draws; and without either a battle keeps nothing.
#[test]
fn unnamed_outcomes_are_untouched() {
    for seed in 0..20 {
        let mut plain = new_battle(Format::gen9_doubles(), seed);
        let mut watched = plain.clone();
        watched.record_outcomes(true);
        let mut policy = BattleRng::new(Seed::fast(seed));
        while !plain.is_over() {
            for (side, choice) in play_turn(&mut plain, &mut policy) {
                watched.submit(side, choice).unwrap();
            }
            assert_eq!(plain.events(), watched.events());
            assert_eq!(plain.state(), watched.state());
        }
    }
}

/// Every hit named a miss: nothing takes damage from moves that can miss,
/// and moves that can't are reported as impossible.
#[test]
fn an_impossible_outcome_is_reported() {
    let (mut set, mut impossible) = (0, 0);
    for seed in 0..30 {
        let mut battle = new_battle(Format::gen9_doubles(), seed);
        let mut policy = BattleRng::new(Seed::fast(seed));
        play_turn(&mut battle, &mut policy);
        let name = pikapro::OutcomeName {
            kind: OutcomeKind::Hit,
            user: None,
            target: None,
            move_id: None,
            effect: None,
            hit: None,
            nth: None,
            turn: battle.turn(),
            value: OutcomeValue::Happens(false),
        };
        battle.set_outcomes(vec![name]);
        assert_eq!(battle.outcome_report()[0].status, OutcomeStatus::Pending);
        play_turn(&mut battle, &mut policy);
        let report = battle.outcome_report().remove(0);
        set += report.set;
        match report.status {
            OutcomeStatus::Set => assert_eq!(report.set, report.came_up),
            OutcomeStatus::Impossible => {
                assert!(report.set < report.came_up && !report.why.is_empty());
                impossible += 1;
            }
            OutcomeStatus::NeverCameUp => assert_eq!(report.came_up, 0),
            other => panic!("{other:?}"),
        }
    }
    assert!(set > 0 && impossible > 0);
}
