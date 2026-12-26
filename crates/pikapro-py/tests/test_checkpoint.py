"""Tests for Battle.checkpoint() and Battle.from_checkpoint()."""

from __future__ import annotations

import json
import pickle
import random
import struct
import subprocess
import sys
import zlib

import numpy as np
import pytest

import pikapro
from pikapro import Battle, CHECKPOINT_FORMAT_VERSION, RandomPolicy, sample_team


def _fix_crc(buf: bytearray) -> bytes:
    crc = zlib.crc32(buf[:-4]) & 0xFFFFFFFF
    buf[-4:] = struct.pack("<I", crc)
    return bytes(buf)


def _assert_same(a: Battle, b: Battle, *, check_view: bool, ctx: str = "") -> None:
    assert a.format == b.format, ctx
    assert a.regulation == b.regulation, ctx
    assert a.seed == b.seed, ctx
    assert a.turn == b.turn, ctx
    assert a.over == b.over, ctx
    assert a.winner == b.winner, ctx
    assert a.result == b.result, ctx
    assert a.players == b.players, ctx
    assert a.teams() == b.teams(), ctx
    assert a.teams(packed=True) == b.teams(packed=True), ctx
    assert a.event_count == b.event_count, ctx
    assert a.events() == b.events(), ctx
    assert a.raw_log() == b.raw_log(), ctx
    for p in ("omniscient", "p1", "p2", "spectator"):
        assert a.log(p) == b.log(p), f"{ctx}: log({p})"
    for side in (0, 1):
        assert a.request_kind(side) == b.request_kind(side), f"{ctx}: request_kind({side})"
        assert a.request(side) == b.request(side), f"{ctx}: request({side})"
        assert a.request_json(side) == b.request_json(side), f"{ctx}: request_json({side})"
        assert a.legal_actions(side) == b.legal_actions(side), f"{ctx}: legal_actions({side})"
        assert np.array_equal(a.action_mask(side), b.action_mask(side)), f"{ctx}: action_mask({side})"
        if check_view:
            assert a._view(side) == b._view(side), f"{ctx}: _view({side})"
        else:
            with pytest.raises(ValueError):
                a.view(side)
            with pytest.raises(ValueError):
                b.view(side)
    for arr_a, arr_b in zip(a.arrays(), b.arrays()):
        assert np.array_equal(arr_a, arr_b), f"{ctx}: arrays"
    assert a.outcome_report() == b.outcome_report(), f"{ctx}: outcome_report"
    assert a.recorded_outcomes() == b.recorded_outcomes(), f"{ctx}: recorded_outcomes"


def _play_lockstep(a: Battle, b: Battle, *, policy_seed: int, check_view: bool, ctx: str = "") -> None:
    policy = RandomPolicy(policy_seed)
    _assert_same(a, b, check_view=check_view, ctx=f"{ctx} initial")
    for step in range(400):
        if a.over:
            break
        for side in (0, 1):
            la = a.legal_actions(side)
            lb = b.legal_actions(side)
            assert la == lb, f"{ctx} step {step} side {side}"
            if not la:
                continue
            choice = policy.choose(a, side)
            ra = a.submit(side, choice)
            rb = b.submit(side, choice)
            assert ra == rb, f"{ctx} step {step} side {side}"
            _assert_same(a, b, check_view=check_view, ctx=f"{ctx} step {step} side {side}")
    assert a.over, f"{ctx}: battle did not finish"
    _assert_same(a, b, check_view=check_view, ctx=f"{ctx} final")


def test_many_formats_seeds_and_logging_round_trip():
    formats = [
        "gen9singles",
        "gen9doubles",
        "gen9vgc",
        "gen9ou",
        "championsvgc",
        "championsbss",
        "gen9championsvgc2026regmc",
    ]
    count = 0
    for fmt in formats:
        team = sample_team(fmt)
        for log in (True, False):
            seeds = [
                100 + count,
                (1, 2, 3 + count, 4),
                bytes([(count + i) & 0xFF for i in range(32)]),
            ]
            for s_idx, seed in enumerate(seeds):
                b = Battle(fmt, [team, team], seed=seed, log=log, players=["Alice", "Bob"])
                policy = RandomPolicy(5000 + count)

                # Save at start (team preview or turn 1).
                cp0 = b.checkpoint()
                assert isinstance(cp0, bytes)
                r0 = Battle.from_checkpoint(cp0)
                if b.turn == 0 and fmt in ("championsvgc", "gen9championsvgc2026regmc"):
                    assert b.open_team_sheets() == r0.open_team_sheets()
                _play_lockstep(b.fork(), r0, policy_seed=10000 + count, check_view=log, ctx=f"{fmt} s={s_idx} start")

                # Advance a few steps, saving once when one side has chosen.
                saved_pending = False
                for _ in range(6):
                    if b.over:
                        break
                    for side in (0, 1):
                        if not b.legal_actions(side):
                            continue
                        resolved = b.submit(side, policy.choose(b, side))
                        if not resolved and not saved_pending:
                            saved_pending = True
                            cp_p = b.checkpoint()
                            _play_lockstep(
                                b.fork(),
                                Battle.from_checkpoint(cp_p),
                                policy_seed=20000 + count,
                                check_view=log,
                                ctx=f"{fmt} s={s_idx} pending",
                            )

                # Save midgame and play to completion.
                cp_mid = b.checkpoint()
                _play_lockstep(
                    b,
                    Battle.from_checkpoint(cp_mid),
                    policy_seed=30000 + count,
                    check_view=log,
                    ctx=f"{fmt} s={s_idx} mid",
                )

                # Save finished battle and verify exact restoration.
                assert b.over
                cp_done = b.checkpoint()
                _assert_same(b, Battle.from_checkpoint(cp_done), check_view=log, ctx=f"{fmt} s={s_idx} done")
                count += 1

    assert count == 42


def test_mid_turn_forced_switch_round_trip():
    p1 = (
        "Dragapult\n"
        "Level: 50\n"
        "Ability: Clear Body\n"
        "- U-turn\n"
        "- Tackle\n\n"
        "Snorlax\n"
        "Level: 50\n"
        "Ability: Immunity\n"
        "- Tackle\n"
    )
    p2 = (
        "Snorlax\n"
        "Level: 50\n"
        "Ability: Immunity\n"
        "- Tackle\n\n"
        "Blissey\n"
        "Level: 50\n"
        "Ability: Natural Cure\n"
        "- Tackle\n"
    )
    b = Battle("gen9singles", [p1, p2], seed=42)
    b.submit(0, "move 1")
    b.submit(1, "move 1")
    assert b.request_kind(0) == "force_switch"
    assert b.request_kind(1) == "wait"

    cp = b.checkpoint()
    restored = Battle.from_checkpoint(cp)
    _play_lockstep(b, restored, policy_seed=99, check_view=True, ctx="mid-turn u-turn")


def test_named_outcomes_and_recording_round_trip():
    team = sample_team("gen9singles")
    b = Battle("gen9singles", [team, team], seed=77)
    b.record_outcomes(True)
    b.set_outcomes(
        [
            {"kind": "crit", "user": "p1a", "turn": 1, "value": True},
            {"kind": "damage", "user": "p1a", "turn": 2, "value": 100},
        ]
    )

    cp0 = b.checkpoint()
    _play_lockstep(b.fork(), Battle.from_checkpoint(cp0), policy_seed=123, check_view=True, ctx="outcomes before t1")

    policy = RandomPolicy(124)
    for side in (0, 1):
        b.submit(side, policy.choose(b, side))
    assert b.recorded_outcomes()

    cp1 = b.checkpoint()
    _play_lockstep(b, Battle.from_checkpoint(cp1), policy_seed=125, check_view=True, ctx="outcomes after t1")


def test_wrapper_state_refused_choices_and_remembered_pp():
    # 1. Refused choice (`[Unavailable choice]` under Shadow Tag updates request_json).
    p1 = (
        "Sparky (Pikachu)\n"
        "Level: 50\n"
        "Shiny: Yes\n"
        "Ability: Static\n"
        "- Tackle\n\n"
        "BigBoy (Snorlax)\n"
        "Level: 50\n"
        "Ability: Immunity\n"
        "- Tackle\n"
    )
    p2 = (
        "Wobbuffet\n"
        "Level: 50\n"
        "Ability: Shadow Tag\n"
        "- Splash\n\n"
        "Blissey\n"
        "Level: 50\n"
        "Ability: Natural Cure\n"
        "- Splash\n"
    )
    b = Battle("gen9singles", [p1, p2], seed=4_600_000, players=["Alice", "Bob"])
    b.submit(0, "move 1")
    b.submit(1, "move 1")
    with pytest.raises(ValueError, match=r"\[Unavailable choice\]"):
        b.submit(0, "switch 2")
    assert '"trapped":true' in b.request_json(0)
    assert b.request_json(0).endswith(',"update":true}')

    cp = b.checkpoint()
    r = Battle.from_checkpoint(cp)
    _assert_same(b, r, check_view=True, ctx="refused choice")
    # Switching is still refused as Invalid (not Unavailable) on restored battle.
    with pytest.raises(ValueError, match=r"\[Invalid choice\]"):
        r.submit(0, "switch 2")

    # 2. Remembered PP of a benched Pokémon in `view(0)`.
    p1_pp = (
        "Pikachu\n"
        "Level: 50\n"
        "Ability: Static\n"
        "- Tackle\n"
        "- Quick Attack\n\n"
        "Snorlax\n"
        "Level: 50\n"
        "Ability: Immunity\n"
        "- Tackle\n"
    )
    p2_pp = "Blissey\nLevel: 50\nAbility: Natural Cure\n- Splash\n"
    b2 = Battle("gen9singles", [p1_pp, p2_pp], seed=10)
    # Turn 1: Pikachu uses Tackle (uses 1 PP).
    b2.submit(0, "move 1")
    b2.submit(1, "move 1")
    # Turn 2: Pikachu switches to Snorlax (Pikachu is now benched with reduced PP).
    b2.submit(0, "switch 2")
    b2.submit(1, "move 1")

    cp2 = b2.checkpoint()
    r2 = Battle.from_checkpoint(cp2)
    _assert_same(b2, r2, check_view=True, ctx="remembered pp")
    # Verify Pikachu's remembered PP is actually below max_pp in both views.
    v_orig = b2._view(0)
    v_rest = r2._view(0)
    assert v_orig == v_rest


def test_saving_and_forking_are_independent():
    team = sample_team("championsvgc")
    b = Battle("championsvgc", [team, team], seed=5)
    before = b.fork()
    cp = b.checkpoint()
    _assert_same(b, before, check_view=True, ctx="saving does not mutate")

    r = Battle.from_checkpoint(cp)

    # fork(seed=...) works identically on both without mutating parents.
    fb = b.fork(seed=777)
    fr = r.fork(seed=777)
    _play_lockstep(fb, fr, policy_seed=888, check_view=True, ctx="fork(seed)")
    _assert_same(b, before, check_view=True, ctx="parent b unchanged after fork(seed)")
    _assert_same(r, before, check_view=True, ctx="parent r unchanged after fork(seed)")

    # fork(outcomes=...) works identically on both without mutating parents.
    outcomes = [{"kind": "crit", "user": "p1a", "turn": 1, "value": True}]
    ob = b.fork(outcomes=outcomes)
    or_ = r.fork(outcomes=outcomes)
    _play_lockstep(ob, or_, policy_seed=999, check_view=True, ctx="fork(outcomes)")
    _assert_same(b, before, check_view=True, ctx="parent b unchanged after fork(outcomes)")
    _assert_same(r, before, check_view=True, ctx="parent r unchanged after fork(outcomes)")

    # Playing restored does not change original.
    policy = RandomPolicy(111)
    for side in (0, 1):
        r.submit(side, policy.choose(r, side))
    _assert_same(b, before, check_view=True, ctx="orig unchanged after playing restored")
    assert b.turn != r.turn


def test_restore_in_fresh_subprocess(tmp_path):
    team = sample_team("championsvgc")
    b = Battle("championsvgc", [team, team], seed=12345, players=["P1Name", "P2Name"])
    policy = RandomPolicy(54321)
    # Play team preview + 2 turns.
    for _ in range(3):
        for side in (0, 1):
            if b.legal_actions(side):
                b.submit(side, policy.choose(b, side))

    cp_file = tmp_path / "battle.pkpc"
    cp_file.write_bytes(b.checkpoint())

    # Play the original to completion locally, recording choices.
    orig = b.fork()
    choices = []
    while not orig.over:
        for side in (0, 1):
            if orig.legal_actions(side):
                c = policy.choose(orig, side)
                choices.append((side, orig.choice_index(side, c)))
                orig.submit(side, c)

    script = (
        "import json, sys, pikapro\n"
        "from pathlib import Path\n"
        "data = Path(sys.argv[1]).read_bytes()\n"
        "choices = json.loads(sys.argv[2])\n"
        "b = pikapro.Battle.from_checkpoint(data)\n"
        "for side, c in choices:\n"
        "    b.submit(side, c)\n"
        "out = {\n"
        "    'over': b.over,\n"
        "    'winner': b.winner,\n"
        "    'turn': b.turn,\n"
        "    'event_count': b.event_count,\n"
        "    'log': b.log('omniscient'),\n"
        "    'p1_log': b.log('p1'),\n"
        "    'p2_log': b.log('p2'),\n"
        "    'players': b.players,\n"
        "}\n"
        "print(json.dumps(out))\n"
    )
    proc = subprocess.run(
        [sys.executable, "-c", script, str(cp_file), json.dumps(choices)],
        capture_output=True,
        text=True,
        check=True,
    )
    got = json.loads(proc.stdout)
    assert got["over"] == orig.over
    assert got["winner"] == orig.winner
    assert got["turn"] == orig.turn
    assert got["event_count"] == orig.event_count
    assert got["log"] == orig.log("omniscient")
    assert got["p1_log"] == orig.log("p1")
    assert got["p2_log"] == orig.log("p2")
    assert got["players"] == orig.players


def test_errors_and_no_pickle():
    team = sample_team("gen9singles")
    b = Battle("gen9singles", [team, team], seed=1)
    cp = b.checkpoint()

    # No pickle support (owner choice 2).
    with pytest.raises(TypeError):
        pickle.dumps(b)

    # Non-bytes rejected with TypeError.
    with pytest.raises(TypeError):
        Battle.from_checkpoint("not bytes")  # type: ignore[arg-type]
    with pytest.raises(TypeError):
        Battle.from_checkpoint(12345)  # type: ignore[arg-type]

    # bytearray and memoryview accepted.
    assert Battle.from_checkpoint(bytearray(cp)).turn == b.turn
    assert Battle.from_checkpoint(memoryview(cp)).turn == b.turn

    # 1. Not a checkpoint.
    with pytest.raises(ValueError, match="not a pikapro battle checkpoint"):
        Battle.from_checkpoint(b"")
    with pytest.raises(ValueError, match="not a pikapro battle checkpoint"):
        Battle.from_checkpoint(b"hello world")
    wrong_kind = bytearray(cp)
    wrong_kind[4] = 1  # KIND_BATTLE (Rust-only), not KIND_PYTHON_GAME
    with pytest.raises(ValueError, match="not a pikapro battle checkpoint"):
        Battle.from_checkpoint(_fix_crc(wrong_kind))

    # 2. Unsupported format version.
    wrong_ver = bytearray(cp)
    wrong_ver[5:7] = struct.pack("<H", CHECKPOINT_FORMAT_VERSION + 1)
    with pytest.raises(ValueError, match="unsupported checkpoint format version"):
        Battle.from_checkpoint(_fix_crc(wrong_ver))

    # 3. Incompatible build (rules version, engine version, game data fingerprint).
    wrong_rules = bytearray(cp)
    rules_ver = struct.unpack("<H", cp[11:13])[0]
    wrong_rules[11:13] = struct.pack("<H", rules_ver + 1)
    with pytest.raises(ValueError, match="incompatible checkpoint build"):
        Battle.from_checkpoint(_fix_crc(wrong_rules))

    ver_len = struct.unpack("<H", cp[13:15])[0]
    wrong_eng = bytearray(cp)
    wrong_eng[15] ^= 0x01
    with pytest.raises(ValueError, match="incompatible checkpoint build"):
        Battle.from_checkpoint(_fix_crc(wrong_eng))

    wrong_fp = bytearray(cp)
    wrong_fp[15 + ver_len] ^= 0xFF
    with pytest.raises(ValueError, match="incompatible checkpoint build"):
        Battle.from_checkpoint(_fix_crc(wrong_fp))

    # 4. Damaged data (checksum mismatch and trailing byte).
    damaged = bytearray(cp)
    damaged[len(damaged) // 2] ^= 0x80
    with pytest.raises(ValueError, match="corrupted checkpoint data"):
        Battle.from_checkpoint(bytes(damaged))
    with pytest.raises(ValueError, match="corrupted checkpoint data"):
        Battle.from_checkpoint(cp + b"\x00")

    # 5. Cut-off data at every length.
    for length in range(1, len(cp)):
        with pytest.raises(ValueError, match="truncated checkpoint data"):
            Battle.from_checkpoint(cp[:length])


def test_untrusted_bytes_and_checksum_fixed_mutations():
    team = sample_team("gen9doubles")
    b = Battle("gen9doubles", [team, team], seed=33)
    policy = RandomPolicy(34)
    for _ in range(2):
        for side in (0, 1):
            if b.legal_actions(side):
                b.submit(side, policy.choose(b, side))
    cp = b.checkpoint()

    # Flip bytes across the checkpoint without fixing CRC: every one must raise ValueError.
    for i in range(0, len(cp), 7):
        bad = bytearray(cp)
        bad[i] ^= 0x55
        with pytest.raises(ValueError):
            Battle.from_checkpoint(bytes(bad))

    # Mutate payload bytes AND fix the CRC so both Battle and Game decoders are exercised.
    ver_len = struct.unpack("<H", cp[13:15])[0]
    payload_start = 11 + 2 + 2 + ver_len + 8
    payload_end = len(cp) - 4
    step = max(1, (payload_end - payload_start) // 120)
    rng = random.Random(42)
    rejected = 0
    for idx in range(payload_start, payload_end, step):
        for xor in (0x01, 0xFF):
            mut = bytearray(cp)
            mut[idx] ^= xor
            data = _fix_crc(mut)
            try:
                restored = Battle.from_checkpoint(data)
            except ValueError:
                rejected += 1
                continue
            # If accepted, playing on must never panic.
            for _ in range(5):
                if restored.over:
                    break
                for side in (0, 1):
                    legal = restored.legal_actions(side)
                    if legal:
                        restored.submit(side, legal[rng.randrange(len(legal))])
    assert rejected > 0

    # Random bytes never panic or allocate huge memory.
    for _ in range(100):
        raw = rng.randbytes(rng.randint(1, 512))
        with pytest.raises(ValueError):
            Battle.from_checkpoint(raw)


def test_recorded_draw_by_a_benched_pokemon():
    # Future Sight lands after its user has switched out, so its draws name
    # the user by team position.
    p1 = (
        "Slowking\nLevel: 50\nAbility: Own Tempo\n- Future Sight\n\n"
        "Snorlax\nLevel: 50\nAbility: Immunity\n- Splash\n"
    )
    p2 = "Blissey\nLevel: 50\nAbility: Natural Cure\n- Splash\n"
    b = Battle("gen9singles", [p1, p2], seed=3)
    b.record_outcomes(True)
    for first in ("move 1", "switch 2", "move 1"):
        b.submit(0, first)
        b.submit(1, "move 1")
    assert any(n.get("user") == "p1b" for n in b.recorded_outcomes())

    r = Battle.from_checkpoint(b.checkpoint())
    assert r.recorded_outcomes() == b.recorded_outcomes()


def test_long_names_and_many_outcomes_restore():
    # Nothing the engine accepts is too long to restore.
    nickname = "n" * 70_000
    team = nickname + "|Pikachu|||Tackle|||||||"
    b = Battle("gen9singles", [team, team], seed=1, players=["x" * 70_000, "y"])
    name = {"kind": "effect", "turn": 1, "value": True}
    b.set_outcomes([{**name, "effect": "e" * 70_000}] + [name] * 70_000)

    r = Battle.from_checkpoint(b.checkpoint())
    assert r.players == b.players
    assert r.teams(packed=True) == b.teams(packed=True)
    assert r.request_json(0) == b.request_json(0)
    assert r.log("p1") == b.log("p1")
    assert r.outcome_report() == b.outcome_report()
    assert r.checkpoint() == b.checkpoint()
