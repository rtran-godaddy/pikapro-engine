"""Named outcomes: Battle.set_outcomes, outcome_report, recorded_outcomes."""

import pytest

import pikapro

ATTACKER = """Garchomp @ Loaded Dice
Ability: Rough Skin
Level: 50
Jolly Nature
- {move}
"""
TARGET = """Blissey @ Leftovers
Ability: Healer
Level: 50
Bold Nature
EVs: 252 HP / 252 Def
- Soft-Boiled
"""


def play(move, outcomes, seed=1, mine=ATTACKER, theirs=TARGET):
    battle = pikapro.Battle("gen9singles", [mine.format(move=move), theirs], seed=seed)
    battle.set_outcomes(outcomes)
    start = battle.event_count
    battle.submit("p1", "move 1")
    battle.submit("p2", "move 1")
    return battle.log(start=start), battle.outcome_report()


def name(kind, value, **about):
    return {"kind": kind, "value": value, **about}


def damage(log):
    line = next(x for x in log if x.startswith("|-damage|p2a"))
    return int(line.split("|")[3].split("/")[0])


@pytest.mark.parametrize("seed", range(6))
def test_hit_crit_and_secondary(seed):
    about = {"user": "p1a", "move": "Rock Slide", "target": "p2a"}
    log, report = play("Rock Slide", [name("hit", False, **about), name("crit", True, **about)], seed)
    assert any(x.startswith("|-miss|p1a") for x in log)
    assert [r["status"] for r in report] == ["set", "never_came_up"]
    wanted = [
        name("hit", True, **about),
        name("crit", True, **about),
        name("effect", True, effect="flinch", **about),
    ]
    log, report = play("Rock Slide", wanted, seed)
    assert any(x.startswith("|-crit|p2a") for x in log)
    assert any(x.startswith("|cant|p2a") and "flinch" in x for x in log)
    assert [r["status"] for r in report] == ["set"] * 3


def test_all_sixteen_damage_rolls():
    left = []
    for roll in range(85, 101):
        log, report = play("Earthquake", [name("damage", roll), name("crit", False)])
        assert [r["status"] for r in report] == ["set", "set"]
        left.append(damage(log))
    assert left == sorted(left, reverse=True) and len(set(left)) > 8


@pytest.mark.parametrize("hits", [4, 5])
def test_number_of_hits(hits):
    log, report = play("Scale Shot", [name("hit", True), name("hits", hits)])
    assert f"|-hitcount|p2a: Blissey|{hits}" in log
    assert report[1]["status"] == "set"
    # Loaded Dice never gives two.
    _, report = play("Scale Shot", [name("hit", True), name("hits", 2)])
    assert report[1]["status"] == "impossible" and report[1]["why"]


@pytest.mark.parametrize("first", ["p1a", "p2a"])
@pytest.mark.parametrize("seed", range(4))
def test_speed_tie(first, seed):
    order = [first, "p2a" if first == "p1a" else "p1a"]
    log, report = play("Earthquake", [name("speed_tie", order)], seed, theirs=ATTACKER.format(move="Earthquake"))
    assert next(x for x in log if x.startswith("|move|")).startswith(f"|move|{first}")
    assert report[0]["status"] == "set"


def test_impossible_outcomes_are_reported():
    # Earthquake can't miss a target at 100 accuracy; a Fire type can't burn.
    _, report = play("Earthquake", [name("hit", False)])
    assert report[0]["status"] == "impossible"
    fire = TARGET.replace("Blissey", "Torkoal").replace("Healer", "White Smoke")
    _, report = play("Fire Fang", [name("hit", True), name("effect", True, effect="brn")], theirs=fire)
    assert report[1]["status"] == "impossible" and "no effect" in report[1]["why"]


def test_order_and_nth():
    _, report = play("Earthquake", [name("crit", True), name("crit", False)])
    assert [r["status"] for r in report] == ["set", "overruled"]
    _, report = play("Earthquake", [name("crit", True, nth=2)])
    assert report[0]["status"] == "never_came_up" and report[0]["came_up"] == 1


def test_turns():
    fast = ATTACKER.replace("Loaded Dice", "Leftovers")
    battle = pikapro.Battle("gen9singles", [fast.format(move="Outrage"), TARGET], seed=1)
    copies = []
    for turns in (2, 3):
        copy = battle.fork(outcomes=[name("turns", turns, effect="lockedmove", target="p1a"), name("crit", False)])
        for _ in range(3):
            if any("|-start|p1a: Garchomp|confusion" in x for x in copy.log()):
                break
            copy.submit("p1", "move 1")
            copy.submit("p2", "move 1")
        copies.append((copy.turn - 1, copy.outcome_report()[0]["status"]))
    assert copies == [(2, "set"), (3, "set")]


def test_pending_fork_and_recording():
    battle = pikapro.Battle("gen9singles", [ATTACKER.format(move="Rock Slide"), TARGET], seed=1)
    copy = battle.fork(outcomes=[name("hit", False, user="p1a"), name("hit", True, turn=3)])
    assert battle.outcome_report() == []
    assert [r["status"] for r in copy.outcome_report()] == ["pending", "pending"]
    copy.record_outcomes()
    copy.submit("p1", "move 1")
    copy.submit("p2", "move 1")
    assert [r["status"] for r in copy.outcome_report()] == ["set", "pending"]
    kept = [o for o in copy.recorded_outcomes() if o["kind"] == "hit"]
    assert kept[0]["value"] is False and kept[0]["move"] == "rockslide"
    again = battle.fork(seed=99, outcomes=copy.recorded_outcomes())
    again.submit("p1", "move 1")
    again.submit("p2", "move 1")
    assert again.log() == copy.log()


@pytest.mark.parametrize(
    "bad",
    [
        {"kind": "luck", "value": True},
        {"kind": "hit"},
        {"kind": "hit", "value": 1},
        {"kind": "hit", "value": True, "effect": "flinch"},
        {"kind": "hit", "value": True, "user": "p3a"},
        {"kind": "hit", "value": True, "user": "p1b"},
        {"kind": "hit", "value": True, "move": "No Such Move"},
        {"kind": "damage", "value": 84},
        {"kind": "damage", "value": True},
        {"kind": "speed_tie", "value": ["p1a"]},
        {"kind": "speed_tie", "value": "p1a"},
        {"kind": "crit", "value": True, "nth": 0},
        {"kind": "crit", "value": True, "turn": 0},
        "hit",
    ],
)
def test_mistakes_raise(bad):
    battle = pikapro.Battle("gen9singles", [ATTACKER.format(move="Rock Slide"), TARGET], seed=1)
    with pytest.raises((ValueError, TypeError), match="outcome"):
        battle.set_outcomes([bad])
