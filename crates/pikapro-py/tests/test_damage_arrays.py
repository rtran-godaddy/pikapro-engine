"""`damage_tables_from_arrays` on board descriptions."""

import numpy as np
import pytest

import pikapro

FORMAT = "gen9doubles"
P = pikapro.POKEMON_COLUMNS.index
S = pikapro.SIDE_COLUMNS.index
F = pikapro.FIELD_COLUMNS.index


def new_battle():
    team = """Talonflame
Ability: Gale Wings
- Brave Bird
- Fire Blast

Snorlax
Ability: Thick Fat
- Tackle

Blissey
Ability: Serene Grace
- Tackle

Jolteon
Ability: Volt Absorb
- Thunderbolt
"""
    return pikapro.Battle(FORMAT, [team, team], seed=7)


def position():
    return tuple(a.copy() for a in new_battle().arrays())


def tables(*positions):
    arrays = [np.stack(group) for group in zip(*positions)]
    return pikapro.damage_tables_from_arrays(FORMAT, *arrays)


@pytest.mark.parametrize("screen", ["reflect", "light_screen", "aurora_veil"])
def test_screen_only_changes_incoming_attacks(screen):
    base, changed = position(), position()
    changed[1][1, S(screen)] = 5
    values, marks, _, _ = tables(base, changed)
    assert marks[0, 0, 0, 0, 1] == 0
    move = int(screen == "light_screen")
    assert values[0, 0, 0, move, 1, 0] > values[1, 0, 0, move, 1, 0] > 0


def test_intimidate_and_hp_changes():
    base, drop, chip = position(), position(), position()
    drop[0][0, :2, P("boost_atk")] = -1
    chip[0][0, 1, P("hp")] -= 1
    values, _, _, _ = tables(base, drop, chip)
    assert values[1, 0, 0, 0, 1, 0] < values[0, 0, 0, 0, 1, 0]


def test_gale_wings_priority_and_partial_hits():
    full, hurt, fire, changed = (position() for _ in range(4))
    for board in (full, hurt):
        board[2][F("terrain")] = pikapro.TERRAIN_CODES.index("Psychic")
        board[2][F("terrain_turns")] = 3
    hurt[0][0, 0, P("hp")] -= 1
    for board in (fire, changed):
        board[0][1, 0, P("ability")] = pikapro.names("abilities", FORMAT).index("Flash Fire")
    changed[0][1, 1, P("boost_evasion")] = 1
    values, _, _, _ = tables(full, hurt, fire, changed)
    assert values[0, 0, 0, 0, 1, 0] == 0 < values[1, 0, 0, 0, 1, 0]
    assert values[2, 0, 0, 1, 0, 0] == 0
    assert values[2, 0, 0, 1, 1, 1] == pytest.approx(0.85)
    assert values[3, 0, 0, 1, 1, 1] < 0.85


def test_invalid_boards_do_not_affect_the_others():
    valid, slot, turns, bench = (position() for _ in range(4))
    slot[1][0, S("active1")] = 2
    turns[2][F("gravity_turns")] = -1
    bench[0][0, 2, P("boost_atk")] = 7
    _, marks, _, speeds = tables(valid, slot, turns, bench, valid)
    assert (marks[1:4] == 4).all() and (speeds[1:4] == 4).all()
    assert (marks[0] != 4).all() and (marks[4] != 4).all()


def test_attack_drop_also_invalidates_opposing_foul_play():
    base, drop = position(), position()
    for board in (base, drop):
        board[0][1, 0, P("move1")] = pikapro.names("moves", FORMAT).index("Foul Play")
    drop[0][0, 1, P("boost_atk")] = -1
    values, _, _, _ = tables(base, drop, base)
    assert values[1, 1, 0, 0, 1, 0] < values[0, 1, 0, 0, 1, 0]


def number(kind, name):
    return pikapro.names(kind, FORMAT).index(name)


def give(board, side, at, *moves):
    """Replaces a Pokemon's moves; None is an empty slot."""
    for i in range(4):
        name = moves[i] if i < len(moves) else None
        slot = [-1, -1, -1, -1] if name is None else [number("moves", name), 10, 10, 0]
        board[0][side, at, P(f"move{i + 1}") : P(f"move{i + 1}") + 4] = slot


@pytest.mark.parametrize("at", [0, 3])
def test_empty_move_slot_before_a_move_is_no_position(at):
    # The engine would close the gap and answer in other columns than asked.
    valid, middle, first = (position() for _ in range(3))
    give(middle, 0, at, "Tackle", None, "Thunderbolt")
    give(first, 0, at, None, "Tackle")
    for boards in ((valid, middle, first, valid), (first, valid, middle)):
        _, marks, _, speeds = tables(*boards)
        for n, board in enumerate(boards):
            bad = board is not valid
            assert (marks[n] == 4).all() == bad and (speeds[n] == 4).all() == bad
            assert bad or not (marks[n] == 4).any()


def test_answers_stay_in_their_move_slots():
    base, swapped = position(), position()
    give(base, 0, 0, "Tackle", "Brave Bird")
    give(swapped, 0, 0, "Brave Bird", "Tackle")
    values, marks, _, _ = tables(base, swapped)
    np.testing.assert_array_equal(values[0, 0, 0, [0, 1]], values[1, 0, 0, [1, 0]])
    assert (values[0, 0, 0, 0, :4, 0] != values[0, 0, 0, 1, :4, 0]).all()
    assert (marks[:, 0, 0, 2:] == 3).all()


def test_active_unnerve_stops_a_resist_berry():
    plain, unnerve, ally = (position() for _ in range(3))
    for board in (plain, unnerve, ally):
        give(board, 0, 0, "Close Combat")
        board[0][1, 1, P("item")] = number("items", "Chople Berry")
    unnerve[0][0, 0, P("ability")] = number("abilities", "Unnerve")
    ally[0][0, 1, P("ability")] = number("abilities", "Unnerve")
    values, marks, _, _ = tables(plain, unnerve, ally)
    damage = values[:, 0, 0, 0, 1, 0]
    assert damage[1] == damage[2] == pytest.approx(2 * damage[0], rel=0.02)
    assert (marks[:, 0, 0, 0, 1] == 0).all()


def test_stellar_boost_is_not_used_up_by_an_earlier_entry():
    board = position()
    give(board, 0, 0, "Tackle", "Headbutt", "Tackle")
    board[0][0, 0, P("tera_type")] = number("types", "Stellar")
    board[0][0, 0, P("terastallized")] = 1
    board[0][1, 1] = board[0][1, 0]
    board[0][1, 1, [P("id"), P("active_slot")]] = 1
    values, marks, _, _ = tables(board)
    assert (marks[0, 0, 0, :3, :2] == 1).all(), "rows don't show which boosts are gone"
    np.testing.assert_array_equal(values[0, 0, 0, 0], values[0, 0, 0, 2])
    np.testing.assert_array_equal(values[0, 0, 0, :3, 0], values[0, 0, 0, :3, 1])


def test_preview_has_no_neighbours():
    playing, preview = position(), position()
    for board in (playing, preview):
        give(board, 0, 0, "Swift")
    preview[1][:, [S("active1"), S("active2")]] = -1
    values, marks, speed, speeds = tables(playing, preview)
    one, spread = values[1, 0, 0, 0, 0, 0], values[0, 0, 0, 0, 0, 0]
    assert spread == pytest.approx(0.75 * one, rel=0.03)
    assert (marks[1, :, :4, 0, :4] == 0).all() and (speeds[1, :, :4] == 0).all()
    np.testing.assert_array_equal(speed[0], speed[1])


def test_volatiles_of_a_reserve_do_not_count():
    base, junk = position(), position()
    junk[0][:, 2:4, [P(f"volatiles{i}") for i in range(4)]] = -1
    values, marks, speed, speeds = tables(base, junk)
    for array in (values, marks, speed, speeds):
        np.testing.assert_array_equal(array[0], array[1])


def test_random_doubling_is_averaged():
    a, b = position(), position()
    give(a, 0, 0, "Fickle Beam", "Fickle Beam", "Dragon Pulse")
    give(b, 0, 0, "Dragon Pulse", "Tackle", "Fickle Beam")
    values, marks, _, _ = tables(a, b, a)
    np.testing.assert_array_equal(values[0, 0, 0, 0], values[1, 0, 0, 2])
    np.testing.assert_array_equal(values[0, 0, 0, 0], values[0, 0, 0, 1])
    # 80 power, twice that three times in ten, against 85.
    ratio = values[0, 0, 0, 0, :2, 0] / values[0, 0, 0, 2, :2, 0]
    np.testing.assert_allclose(ratio, 80 * 1.3 / 85, rtol=0.04)
    assert (marks[0, 0, 0, 0, :4] == 1).all()


def check(result, batch, types):
    """The shapes and dtypes of `(values, marks, speeds[, speed_marks])`."""
    shapes = [(2, 6, 4, 6, 2), (2, 6, 4, 6), (2, 6), (2, 6)]
    assert len(result) == len(types)
    for array, shape, dtype in zip(result, shapes, types):
        assert array.shape == batch + shape
        assert array.dtype == dtype


LIVE = [np.float32, np.uint8, np.int32]
ROWS = LIVE + [np.uint8]


def test_shapes_and_dtypes():
    battle = new_battle()
    check(battle.damage_table(), (), LIVE)
    check(pikapro.damage_tables([battle, battle]), (2,), LIVE)
    check(tables(position(), position()), (2,), ROWS)


def test_empty_batches():
    empty = [np.zeros((0, *a.shape), dtype=np.int32) for a in position()]
    check(pikapro.damage_tables_from_arrays(FORMAT, *empty), (0,), ROWS)
    check(pikapro.damage_tables_from_arrays(FORMAT, *empty, extra=[]), (0,), ROWS)
    check(pikapro.damage_tables([]), (0,), LIVE)


def test_rows_of_a_battle_give_its_table():
    battle = new_battle()
    live = pikapro.damage_tables([battle])
    rows = pikapro.damage_tables_from_arrays(FORMAT, *(a[None] for a in battle.arrays()))
    known = rows[1] == 0
    assert known.sum() > 20
    np.testing.assert_array_equal(rows[0][known], live[0][known])
    np.testing.assert_array_equal(rows[1][known], live[1][known])
    exact = rows[3] != 1
    np.testing.assert_array_equal(rows[2][exact], live[2][exact])


def test_batches_of_the_wrong_form_are_rejected():
    pokemon, sides, field = (a[None] for a in position())
    good = [pokemon, sides, field]
    # The number of dimensions and the dtype are part of the argument's type.
    for wrong in ([pokemon[0], sides, field], [pokemon.astype(np.int64), sides, field]):
        with pytest.raises(TypeError):
            pikapro.damage_tables_from_arrays(FORMAT, *wrong)
    for wrong in (
        [pokemon, sides[:, :1], field],
        [pokemon, sides, field[:, :-1]],
        [pokemon, sides.repeat(2, axis=0), field],
        [np.asfortranarray(pokemon), sides, field],
    ):
        with pytest.raises(ValueError):
            pikapro.damage_tables_from_arrays(FORMAT, *wrong)
    with pytest.raises(ValueError):
        pikapro.damage_tables_from_arrays(FORMAT, *good, extra=[None, None])
    with pytest.raises(ValueError):
        pikapro.damage_tables_from_arrays("no such format", *good)
