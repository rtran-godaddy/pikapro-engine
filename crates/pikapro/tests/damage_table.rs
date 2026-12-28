//! [`Battle::damage_table`] in set positions: the effects an entry has to
//! calculate with and then undo.

mod common;

use common::{mon, singles, turn};
use pikapro::data::gen9::{abilities as a, items as i, moves as m, species as s};
use pikapro::state::Volatiles;
use pikapro::{
    Battle, BattleOptions, Choice, DamageEntry, DamageMark, Format, PokemonSet, Seed, SideId, SlotAction, Team,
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

/// In Singles the second team position is a benched Pokémon, left as it is.
#[test]
fn singles_has_one_slot() {
    let battle = singles(
        vec![inert(s::PIKACHU, &[m::TACKLE]), bystander()],
        vec![bystander(), inert(s::PIKACHU, &[m::TACKLE])],
        1,
    );
    assert!(entry(&battle, 0, 0).damage > 0.0);
    assert_eq!(entry(&battle, 0, 1).mark, DamageMark::Nothing);
}
