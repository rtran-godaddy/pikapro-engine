//! Unit tests for `pikapro::query` (`query_hit` and `query_order`).

use pikapro::data::gen9::{abilities as a, items as i, moves as m, species as s};
use pikapro::data::{Nature, Stats};
use pikapro::query::{
    Board, BoardExtra, DeclaredAction, DeclaredActionKind, HitQuery, QueryStatus, query_hit, query_order,
};
use pikapro::state::{Terrain, Volatiles, Weather};
use pikapro::{Battle, BattleOptions, Format, Gimmick, Investment, PokemonSet, Seed, SideId, Team};

const P1A: pikapro::Position = pikapro::Position::new(SideId::P1, 0);
const P2A: pikapro::Position = pikapro::Position::new(SideId::P2, 0);

fn set(
    species: pikapro::data::SpeciesId,
    ability: pikapro::data::AbilityId,
    moves: &[pikapro::data::MoveId],
) -> PokemonSet {
    PokemonSet::new(species)
        .with_level(50)
        .with_ability(ability)
        .with_nature(Nature::Serious)
        .with_investment(Investment::Evs { evs: Stats::splat(0), ivs: Stats::splat(31) })
        .with_moves(moves)
}

fn battle_of(format: Format, t1: Vec<PokemonSet>, t2: Vec<PokemonSet>) -> Battle {
    Battle::new(format, [Team::new(t1), Team::new(t2)], BattleOptions::new(Seed::fast(1))).unwrap()
}

#[test]
fn aerilate_hyper_voice_and_weather_ball() {
    // Mega Salamence (Aerilate) Hyper Voice hits Gengar.
    let b = battle_of(
        Format::gen9_singles(),
        vec![set(s::SALAMENCE_MEGA, a::AERILATE, &[m::HYPER_VOICE, m::WEATHER_BALL])],
        vec![set(s::GENGAR, a::CURSED_BODY, &[m::SPLASH])],
    );
    let board = Board::from_state(b.format().clone(), *b.state(), BoardExtra::default()).unwrap();
    let hit = query_hit(
        &board,
        &HitQuery { user: P1A, move_id: m::HYPER_VOICE, target: P2A, crit: false, declared_actions: vec![] },
    );
    assert_eq!(hit.status, QueryStatus::Ok);
    assert!(hit.damage[0] > 0 && hit.damage[15] >= hit.damage[0]);

    // Without Aerilate, Hyper Voice is Normal -> no_effect on Gengar.
    let b_no = battle_of(
        Format::gen9_singles(),
        vec![set(s::SALAMENCE_MEGA, a::INTIMIDATE, &[m::HYPER_VOICE])],
        vec![set(s::GENGAR, a::CURSED_BODY, &[m::SPLASH])],
    );
    let board_no = Board::from_state(b_no.format().clone(), *b_no.state(), BoardExtra::default()).unwrap();
    let hit_no = query_hit(
        &board_no,
        &HitQuery { user: P1A, move_id: m::HYPER_VOICE, target: P2A, crit: false, declared_actions: vec![] },
    );
    assert_eq!(hit_no.status, QueryStatus::NoEffect);

    // In Rain, Weather Ball becomes Water (not Flying via Aerilate!) and doubles power to 100.
    let mut state = *b.state();
    state.field.weather = Some(Weather::Rain);
    state.field.weather_turns = 5;
    let board_rain = Board::from_state(b.format().clone(), state, BoardExtra::default()).unwrap();
    let wb_aerilate = query_hit(
        &board_rain,
        &HitQuery { user: P1A, move_id: m::WEATHER_BALL, target: P2A, crit: false, declared_actions: vec![] },
    );
    assert_eq!(wb_aerilate.status, QueryStatus::Ok);

    // Same Weather Ball without Aerilate in Rain should deal identical damage (Aerilate didn't touch it).
    let mut state_no = *b_no.state();
    state_no.field.weather = Some(Weather::Rain);
    state_no.field.weather_turns = 5;
    let board_rain_no = Board::from_state(b_no.format().clone(), state_no, BoardExtra::default()).unwrap();
    let wb_plain = query_hit(
        &board_rain_no,
        &HitQuery { user: P1A, move_id: m::WEATHER_BALL, target: P2A, crit: false, declared_actions: vec![] },
    );
    assert_eq!(wb_aerilate.damage, wb_plain.damage);
}

#[test]
fn weather_rain_and_cloud_nine() {
    let b = battle_of(
        Format::gen9_singles(),
        vec![set(s::KYOGRE, a::PRESSURE, &[m::WATER_PULSE, m::WEATHER_BALL])],
        vec![set(s::BLISSEY, a::SERENE_GRACE, &[m::SPLASH])],
    );
    let dry_board = Board::from_state(b.format().clone(), *b.state(), BoardExtra::default()).unwrap();
    let dry = query_hit(
        &dry_board,
        &HitQuery { user: P1A, move_id: m::WATER_PULSE, target: P2A, crit: false, declared_actions: vec![] },
    );

    let mut rain_state = *b.state();
    rain_state.field.weather = Some(Weather::Rain);
    rain_state.field.weather_turns = 5;
    let rain_board = Board::from_state(b.format().clone(), rain_state, BoardExtra::default()).unwrap();
    let rain = query_hit(
        &rain_board,
        &HitQuery { user: P1A, move_id: m::WATER_PULSE, target: P2A, crit: false, declared_actions: vec![] },
    );
    assert!(rain.damage[0] > dry.damage[15]);

    // Cloud Nine suppresses rain -> neutral damage, same as dry.
    let mut c9_state = rain_state;
    c9_state.at_mut(P2A).unwrap().ability = a::CLOUD_NINE;
    let c9_board = Board::from_state(b.format().clone(), c9_state, BoardExtra::default()).unwrap();
    let c9 = query_hit(
        &c9_board,
        &HitQuery { user: P1A, move_id: m::WATER_PULSE, target: P2A, crit: false, declared_actions: vec![] },
    );
    assert_eq!(c9.damage, dry.damage);
}

#[test]
fn priority_prankster_and_psychic_terrain() {
    // Prankster Tailwind (slower Murkrow) moves before faster Dragapult's Dragon Claw.
    let b = battle_of(
        Format::gen9_singles(),
        vec![set(s::MURKROW, a::PRANKSTER, &[m::TAILWIND])],
        vec![set(s::DRAGAPULT, a::CLEAR_BODY, &[m::DRAGON_CLAW])],
    );
    let board = Board::from_state(b.format().clone(), *b.state(), BoardExtra::default()).unwrap();
    let res = query_order(
        &board,
        &[
            DeclaredAction {
                user: P1A,
                kind: DeclaredActionKind::Move { move_id: m::TAILWIND, target: None, gimmick: None },
            },
            DeclaredAction {
                user: P2A,
                kind: DeclaredActionKind::Move { move_id: m::DRAGON_CLAW, target: Some(P1A), gimmick: None },
            },
        ],
    );
    assert_eq!(res.status, QueryStatus::Ok);
    assert_eq!(res.actions[0].user, P1A);
    assert_eq!(res.actions[0].priority_tenths, 10);
    assert_eq!(res.actions[1].user, P2A);
    assert_eq!(res.actions[1].priority_tenths, 0);
    assert!(res.actions[1].speed > res.actions[0].speed);

    // Fake Out into grounded target in Psychic Terrain -> stopped.
    let b2 = battle_of(
        Format::gen9_singles(),
        vec![set(s::INCINEROAR, a::INTIMIDATE, &[m::FAKE_OUT])],
        vec![set(s::BLISSEY, a::SERENE_GRACE, &[m::SPLASH])],
    );
    let mut pt_state = *b2.state();
    pt_state.field.terrain = Some(Terrain::Psychic);
    pt_state.field.terrain_turns = 5;
    let pt_board = Board::from_state(b2.format().clone(), pt_state, BoardExtra::default()).unwrap();
    let stopped = query_hit(
        &pt_board,
        &HitQuery { user: P1A, move_id: m::FAKE_OUT, target: P2A, crit: false, declared_actions: vec![] },
    );
    assert_eq!(stopped.status, QueryStatus::Stopped);
    assert_eq!(stopped.reason, "psychic_terrain");

    // Fake Out into Flying target in Psychic Terrain -> ok.
    let b3 = battle_of(
        Format::gen9_singles(),
        vec![set(s::INCINEROAR, a::INTIMIDATE, &[m::FAKE_OUT])],
        vec![set(s::TORNADUS, a::PRANKSTER, &[m::SPLASH])],
    );
    let mut pt_fly = *b3.state();
    pt_fly.field.terrain = Some(Terrain::Psychic);
    pt_fly.field.terrain_turns = 5;
    let pt_fly_board = Board::from_state(b3.format().clone(), pt_fly, BoardExtra::default()).unwrap();
    let ok = query_hit(
        &pt_fly_board,
        &HitQuery { user: P1A, move_id: m::FAKE_OUT, target: P2A, crit: false, declared_actions: vec![] },
    );
    assert_eq!(ok.status, QueryStatus::Ok);
    assert!(ok.damage[0] > 0);
}

#[test]
fn unburden_speed_and_suppression() {
    let b = battle_of(
        Format::gen9_singles(),
        vec![set(s::HAWLUCHA, a::UNBURDEN, &[m::ACROBATICS])],
        vec![set(s::BLISSEY, a::SERENE_GRACE, &[m::SPLASH])],
    );
    let actions = [
        DeclaredAction {
            user: P1A,
            kind: DeclaredActionKind::Move { move_id: m::ACROBATICS, target: Some(P2A), gimmick: None },
        },
        DeclaredAction {
            user: P2A,
            kind: DeclaredActionKind::Move { move_id: m::SPLASH, target: None, gimmick: None },
        },
    ];
    // Missing unburden state on itemless Unburden mon -> unsupported.
    let missing = Board::from_state(b.format().clone(), *b.state(), BoardExtra::default()).unwrap();
    let res = query_order(&missing, &actions);
    assert_eq!(res.status, QueryStatus::Unsupported);
    assert_eq!(res.reason, "unburden");

    // Explicitly false -> base speed.
    let mut ex_off = BoardExtra::default();
    ex_off.pokemon[0][0].unburden = Some(false);
    let off_board = Board::from_state(b.format().clone(), *b.state(), ex_off).unwrap();
    let off = query_order(&off_board, &actions);
    assert_eq!(off.status, QueryStatus::Ok);
    let base_speed = off.actions.iter().find(|a| a.user == P1A).unwrap().speed;

    // Explicitly true, no item, not suppressed -> 2x speed.
    let mut on_state = *b.state();
    on_state.at_mut(P1A).unwrap().volatiles.set(Volatiles::UNBURDEN);
    let mut ex_on = BoardExtra::default();
    ex_on.pokemon[0][0].unburden = Some(true);
    let on_board = Board::from_state(b.format().clone(), on_state, ex_on).unwrap();
    let on = query_order(&on_board, &actions);
    assert_eq!(on.status, QueryStatus::Ok);
    assert_eq!(on.actions.iter().find(|a| a.user == P1A).unwrap().speed, base_speed * 2);

    // Holding an item -> does NOT double.
    let mut held_state = on_state;
    held_state.at_mut(P1A).unwrap().item = Some(i::LEFTOVERS);
    let held_board = Board::from_state(b.format().clone(), held_state, ex_on).unwrap();
    let held = query_order(&held_board, &actions);
    assert_eq!(held.actions.iter().find(|a| a.user == P1A).unwrap().speed, base_speed);

    // Suppressed by Gastro Acid -> does NOT double.
    let mut sup_state = on_state;
    sup_state.at_mut(P1A).unwrap().volatiles.set(Volatiles::GASTRO_ACID);
    let sup_board = Board::from_state(b.format().clone(), sup_state, ex_on).unwrap();
    let sup = query_order(&sup_board, &actions);
    assert_eq!(sup.actions.iter().find(|a| a.user == P1A).unwrap().speed, base_speed);
}

#[test]
fn speed_ties_and_trick_room_and_quick_claw_and_mega_refused() {
    let b = battle_of(
        Format::gen9_singles(),
        vec![set(s::GARCHOMP, a::ROUGH_SKIN, &[m::EARTHQUAKE]).with_item(i::QUICK_CLAW)],
        vec![set(s::GARCHOMP, a::ROUGH_SKIN, &[m::EARTHQUAKE])],
    );
    let actions = [
        DeclaredAction {
            user: P1A,
            kind: DeclaredActionKind::Move { move_id: m::EARTHQUAKE, target: Some(P2A), gimmick: None },
        },
        DeclaredAction {
            user: P2A,
            kind: DeclaredActionKind::Move { move_id: m::EARTHQUAKE, target: Some(P1A), gimmick: None },
        },
    ];
    let board = Board::from_state(b.format().clone(), *b.state(), BoardExtra::default()).unwrap();
    let res = query_order(&board, &actions);
    assert_eq!(res.status, QueryStatus::Ok);
    assert_eq!(res.actions[0].tie_group, 0);
    assert_eq!(res.actions[1].tie_group, 0);
    assert_eq!(res.actions[0].speed, res.actions[1].speed);
    assert_eq!(res.actions[0].chance_effects, vec!["quickclaw"]);
    assert!(res.actions[1].chance_effects.is_empty());

    // Trick Room preserves tie group.
    let mut tr_state = *b.state();
    tr_state.field.trick_room_turns = 4;
    let tr_board = Board::from_state(b.format().clone(), tr_state, BoardExtra::default()).unwrap();
    let tr = query_order(&tr_board, &actions);
    assert_eq!(tr.status, QueryStatus::Ok);
    assert_eq!(tr.actions[0].tie_group, 0);
    assert_eq!(tr.actions[1].tie_group, 0);
    assert_eq!(tr.actions[0].speed, tr.actions[1].speed);

    // Declared Mega Evolution is refused.
    let mega_res = query_order(
        &board,
        &[DeclaredAction {
            user: P1A,
            kind: DeclaredActionKind::Move {
                move_id: m::EARTHQUAKE,
                target: Some(P2A),
                gimmick: Some(Gimmick::MegaEvolve),
            },
        }],
    );
    assert_eq!(mega_res.status, QueryStatus::Unsupported);
    assert_eq!(mega_res.reason, "mega_evolution");
}
