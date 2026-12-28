//! [`Battle::damage_table`] in set positions: the effects an entry has to
//! calculate with and then undo.

mod common;

use common::{mon, new_battle, singles, turn};
use pikapro::data::gen9::{abilities as a, items as i, moves as m, species as s};
use pikapro::state::Volatiles;
use pikapro::testing::active_speed;
use pikapro::{
    Battle, BattleEvent, BattleOptions, Choice, DamageEntry, DamageMark, Format, PokemonSet, Seed, SideId, SlotAction,
    Team,
};

fn doubles(p1: [PokemonSet; 2], p2: [PokemonSet; 2]) -> Battle {
    let teams = [Team::new(p1.to_vec()), Team::new(p2.to_vec())];
    Battle::new(Format::gen9_doubles(), teams, BattleOptions::new(Seed::fast(1))).unwrap()
}

/// A Pokémon whose ability does nothing here.
fn inert(species: pikapro::data::SpeciesId, moves: &[pikapro::data::MoveId]) -> PokemonSet {
    mon(species, 50, moves).with_ability(a::HONEY_GATHER)
}

fn bystander() -> PokemonSet {
    inert(s::SNORLAX, &[m::SPLASH])
}

/// P1's first Pokémon's move `slot` against the foe at `foe`.
fn entry(battle: &Battle, slot: usize, foe: usize) -> DamageEntry {
    battle.damage_table().entries[0][0][slot][foe]
}

/// The first entry as a share of the second.
fn ratio(a: DamageEntry, b: DamageEntry) -> f32 {
    assert_eq!((a.mark, b.mark), (DamageMark::Calculated, DamageMark::Calculated));
    a.damage / b.damage
}

fn use_move(index: u8) -> SlotAction {
    SlotAction::Move { index, target: None, gimmick: None }
}

#[test]
fn an_eaten_berry_and_symbiosis_are_undone() {
    let game = |item| {
        let target = inert(s::SNORLAX, &[m::SPLASH]);
        let target = match item {
            Some(item) => target.with_item(item),
            None => target,
        };
        let ally = mon(s::ORANGURU, 50, &[m::SPLASH]).with_ability(a::SYMBIOSIS).with_item(i::LEFTOVERS);
        doubles([inert(s::PIKACHU, &[m::TACKLE, m::SCRATCH]), bystander()], [target, ally])
    };
    let with = game(Some(i::CHILAN_BERRY));
    // Both moves find the Berry still there.
    assert_eq!(entry(&with, 0, 0).damage, entry(&with, 1, 0).damage);
    assert!((0.45..0.55).contains(&ratio(entry(&with, 0, 0), entry(&game(None), 0, 0))));
}

#[test]
fn screens_break_for_the_move_that_breaks_them_only() {
    let mut battle = doubles(
        [inert(s::MACHAMP, &[m::BRICK_BREAK, m::TACKLE, m::SPLASH]), bystander()],
        [inert(s::SNORLAX, &[m::REFLECT, m::SPLASH]), bystander()],
    );
    let (breaks, tackle) = (entry(&battle, 0, 0), entry(&battle, 1, 0));
    turn(&mut battle, Choice::doubles(use_move(2), use_move(0)), Choice::doubles(use_move(0), use_move(0)));
    assert_eq!(entry(&battle, 0, 0).damage, breaks.damage);
    assert!((0.6..0.75).contains(&ratio(entry(&battle, 1, 0), tackle)));
}

#[test]
fn a_gem_powers_its_move_up() {
    let game = |user: PokemonSet| doubles([user, bystander()], [bystander(), bystander()]);
    let plain = inert(s::PIKACHU, &[m::TACKLE]);
    let gem = game(plain.clone().with_item(i::NORMAL_GEM));
    assert!((1.25..1.35).contains(&ratio(entry(&gem, 0, 0), entry(&game(plain), 0, 0))));
}

#[test]
fn aura_break_turns_an_aura_round() {
    let game =
        |ally: PokemonSet, foe: PokemonSet| doubles([inert(s::PIKACHU, &[m::DARK_PULSE]), ally], [bystander(), foe]);
    let moves: &[pikapro::data::MoveId] = &[m::SPLASH];
    let plain = game(inert(s::ZYGARDE, moves), inert(s::YVELTAL, moves));
    let broken = game(
        mon(s::ZYGARDE, 50, moves).with_ability(a::AURA_BREAK),
        mon(s::YVELTAL, 50, moves).with_ability(a::DARK_AURA),
    );
    assert!((0.72..0.78).contains(&ratio(entry(&broken, 0, 0), entry(&plain, 0, 0))));
}

#[test]
fn spectral_thief_steals_the_boosts_before_its_damage_only() {
    let mut battle = doubles(
        [inert(s::MACHAMP, &[m::SPECTRAL_THIEF, m::SHADOW_CLAW, m::SPLASH]), bystander()],
        [inert(s::GARCHOMP, &[m::IRON_DEFENSE, m::SPLASH]), bystander()],
    );
    let (thief, claw) = (entry(&battle, 0, 0), entry(&battle, 1, 0));
    turn(&mut battle, Choice::doubles(use_move(2), use_move(0)), Choice::doubles(use_move(0), use_move(0)));
    assert_eq!(entry(&battle, 0, 0).damage, thief.damage);
    assert!((0.45..0.55).contains(&ratio(entry(&battle, 1, 0), claw)));
}

#[test]
fn a_commanding_tatsugiri_cannot_be_hit() {
    let battle = doubles(
        [inert(s::PIKACHU, &[m::THUNDERBOLT]), bystander()],
        [mon(s::TATSUGIRI, 50, &[m::SPLASH]).with_ability(a::COMMANDER), inert(s::DONDOZO, &[m::SPLASH])],
    );
    assert!(battle.state().side(SideId::P2).team[0].volatiles.has(Volatiles::COMMANDING));
    let got = entry(&battle, 0, 0);
    assert_eq!((got.damage, got.hit, got.mark), (0.0, 0.0, DamageMark::Calculated));
    assert!(entry(&battle, 0, 1).damage > 0.0);
}

/// Each branch of Fickle Beam's power meets the resist Berry.
#[test]
fn both_powers_of_fickle_beam_meet_the_berry() {
    let game = |target: PokemonSet| doubles([inert(s::PIKACHU, &[m::FICKLE_BEAM]), bystander()], [target, bystander()]);
    let plain = inert(s::GARCHOMP, &[m::SPLASH]);
    let berry = entry(&game(plain.clone().with_item(i::HABAN_BERRY)), 0, 0);
    let bare = entry(&game(plain), 0, 0);
    assert!((0.45..0.55).contains(&(berry.damage / bare.damage)));
}

#[test]
fn flash_fire_in_the_other_slot_changes_nothing() {
    let game = |foes| doubles([inert(s::CHARIZARD, &[m::HEAT_WAVE, m::FLAMETHROWER]), bystander()], foes);
    let heatran = || mon(s::HEATRAN, 50, &[m::SPLASH]).with_ability(a::FLASH_FIRE);
    let first = game([heatran(), bystander()]);
    let second = game([bystander(), heatran()]);
    for slot in 0..2 {
        assert_eq!(entry(&first, slot, 1), entry(&second, slot, 0));
        assert_eq!(entry(&first, slot, 0).damage, 0.0);
    }
}

/// In Singles the second team position is a benched Pokémon.
#[test]
fn singles_has_one_slot() {
    let battle = singles(
        vec![inert(s::PIKACHU, &[m::TACKLE]), bystander()],
        vec![bystander(), inert(s::PIKACHU, &[m::TACKLE])],
        1,
    );
    assert!(entry(&battle, 0, 0).damage > 0.0);
    // The benched one is counted, as the foe it would be.
    assert!(entry(&battle, 0, 1).damage > 0.0);
}

/// Both teams of [`full_game`], in their first order.
fn full_teams() -> [[PokemonSet; 4]; 2] {
    let p1 = [
        inert(s::PIKACHU, &[m::TACKLE, m::SCRATCH]),
        mon(s::ORANGURU, 50, &[m::PSYCHIC]).with_ability(a::SYMBIOSIS).with_item(i::LEFTOVERS),
        inert(s::MACHAMP, &[m::BRICK_BREAK, m::TACKLE]).with_item(i::NORMAL_GEM),
        inert(s::CHARIZARD, &[m::HEAT_WAVE]),
    ];
    let p2 = [
        inert(s::SNORLAX, &[m::TACKLE]).with_item(i::CHILAN_BERRY),
        mon(s::ORANGURU, 50, &[m::PSYCHIC]).with_ability(a::SYMBIOSIS).with_item(i::LEFTOVERS),
        inert(s::GARCHOMP, &[m::TACKLE]).with_item(i::HABAN_BERRY),
        inert(s::HEATRAN, &[m::FLAMETHROWER]).with_item(i::CHILAN_BERRY),
    ];
    [p1, p2]
}

/// Four a side with Berries, a Gem, Symbiosis and screen breakers on the
/// bench, in the orders given for the benched pairs.
fn full_game(p1_bench: [usize; 2], p2_bench: [usize; 2]) -> Battle {
    let [p1, p2] = full_teams();
    let team = |sets: &[PokemonSet; 4], bench: [usize; 2]| {
        Team::new([0, 1, bench[0], bench[1]].map(|n| sets[n].clone()).to_vec())
    };
    let teams = [team(&p1, p1_bench), team(&p2, p2_bench)];
    Battle::new(Format::gen9_doubles(), teams, BattleOptions::new(Seed::fast(1))).unwrap()
}

/// Entries as bits, to compare NaNs too.
fn bits(e: DamageEntry) -> (u32, u32, DamageMark) {
    (e.damage.to_bits(), e.hit.to_bits(), e.mark)
}

#[test]
fn the_order_of_the_bench_changes_no_entry() {
    let first = full_game([2, 3], [2, 3]).damage_table();
    let second = full_game([3, 2], [3, 2]).damage_table();
    let at = [0, 1, 3, 2];
    for side in 0..2 {
        for (user, slot, foe) in (0..4).flat_map(|u| (0..4).flat_map(move |s| (0..4).map(move |f| (u, s, f)))) {
            assert_eq!(
                bits(first.entries[side][user][slot][foe]),
                bits(second.entries[side][at[user]][slot][at[foe]]),
                "side {side} user {user} move {slot} foe {foe}"
            );
        }
    }
    for side in 0..2 {
        for (user, &moved) in at.iter().enumerate() {
            assert_eq!(first.speed[side][user], second.speed[side][moved]);
            assert_eq!(first.speed_marks[side][user], DamageMark::Calculated);
        }
    }
    assert_eq!(first.entries[0][2][0][0].mark, DamageMark::Calculated);
}

/// A benched Pokémon's entries are those it has in the slot it would take,
/// with the Berries and Gem that are used up along the way.
#[test]
fn a_benched_pokemon_stands_in_the_first_slot() {
    let benched = full_game([2, 3], [2, 3]).damage_table();
    for (at, order) in [(2, [2, 1, 0, 3]), (3, [3, 1, 2, 0])] {
        let [p1, p2] = full_teams();
        let teams = [Team::new(order.map(|n: usize| p1[n].clone()).to_vec()), Team::new(p2.to_vec())];
        let led = Battle::new(Format::gen9_doubles(), teams, BattleOptions::new(Seed::fast(1))).unwrap();
        let led = led.damage_table();
        for slot in 0..4 {
            for foe in 0..2 {
                assert_eq!(
                    bits(benched.entries[0][at][slot][foe]),
                    bits(led.entries[0][0][slot][foe]),
                    "team position {at} move {slot} foe {foe}"
                );
            }
        }
        assert_eq!(benched.speed[0][at], led.speed[0][0], "team position {at}");
    }
}

/// Speeds are the game's own, and in its order: with a Choice Scarf, an Iron
/// Ball, Tailwind and Trick Room, which turns them round.
#[test]
fn speeds_are_those_the_turn_is_played_in() {
    let mut battle = doubles(
        [inert(s::PIKACHU, &[m::SPLASH]).with_item(i::CHOICE_SCARF), inert(s::MACHAMP, &[m::TAILWIND, m::SPLASH])],
        [inert(s::GARCHOMP, &[m::SPLASH]).with_item(i::IRON_BALL), inert(s::DRAGAPULT, &[m::TRICK_ROOM, m::SPLASH])],
    );
    let check = |battle: &Battle| {
        let table = battle.damage_table();
        let trick_room = battle.state().field.trick_room_turns > 0;
        for side in SideId::BOTH {
            for slot in 0..2 {
                let now = active_speed(battle, side, slot).unwrap() as i32;
                let want = if trick_room { 10000 - now } else { now };
                assert_eq!(table.speed[side.index()][slot], want, "{side:?} {slot}");
                assert_eq!(table.speed_marks[side.index()][slot], DamageMark::Calculated);
            }
            assert_eq!(table.speed_marks[side.index()][2], DamageMark::Nothing);
        }
        table.speed
    };
    let before = check(&battle);
    turn(&mut battle, Choice::doubles(use_move(0), use_move(0)), Choice::doubles(use_move(0), use_move(0)));
    let after = check(&battle);
    assert_ne!(before, after);
    // Splash all round: the moves come in the order of the table's Speeds.
    turn(&mut battle, Choice::doubles(use_move(0), use_move(1)), Choice::doubles(use_move(0), use_move(1)));
    let movers: Vec<i32> = battle
        .events()
        .iter()
        .filter_map(|e| match e {
            BattleEvent::Move { user, .. } => Some(after[user.pos.side.index()][user.pos.slot as usize]),
            _ => None,
        })
        .collect();
    assert_eq!(movers.len(), 4);
    assert!(movers.is_sorted_by(|a, b| a >= b), "{movers:?}");
}

#[test]
fn team_preview_has_every_speed() {
    let format = Format::gen9_vgc();
    let battle = new_battle(format, 1);
    let table = battle.damage_table();
    for side in SideId::BOTH {
        let team = &battle.state().side(side).team;
        for at in 0..team.len() {
            assert!(table.speed[side.index()][at] > 0);
            assert_eq!(table.speed_marks[side.index()][at], DamageMark::Calculated);
        }
    }
    // One on one: an entry for a damaging move against every foe.
    let entries = table.entries.iter().flatten().flatten().flatten();
    assert!(entries.filter(|e| e.mark == DamageMark::Calculated).count() > 0);
}
