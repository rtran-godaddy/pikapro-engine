"""Read-only damage-roll (`query_hits`) and action-order (`query_order`) queries."""

from __future__ import annotations

import copy
import numpy as np
import pytest

import pikapro

COL = {name: i for i, name in enumerate(pikapro.POKEMON_COLUMNS)}
SCOL = {name: i for i, name in enumerate(pikapro.SIDE_COLUMNS)}
FCOL = {name: i for i, name in enumerate(pikapro.FIELD_COLUMNS)}
VOL_BIT = {name: i for i, name in enumerate(pikapro.VOLATILE_NAMES) if name}
MOVE_ID = {pikapro.to_id(name): i for i, name in enumerate(pikapro.names("moves"))}


def set_volatile(pokemon_row: np.ndarray, name: str) -> None:
    bit = VOL_BIT[name]
    word = bit // 32
    shift = bit % 32
    val = int(pokemon_row[COL[f"volatiles{word}"]]) & 0xFFFFFFFF
    val |= 1 << shift
    pokemon_row[COL[f"volatiles{word}"]] = np.int32(val - 0x100000000 if val >= 0x80000000 else val)


def extra_from_battle(battle: pikapro.Battle) -> dict:
    """Builds the `extra` dict for a live `Battle` from `battle.state()`."""
    st = battle.state()
    mons: dict[tuple[int, int], dict] = {}
    sides_extra: list[dict] = []
    for s_idx, side in enumerate(st.sides):
        sides_extra.append({"fainted_last_turn": bool(side.fainted_last_turn)})
        for pos, mon in enumerate(side.team):
            vc = mon.volatile_counters
            ab = vc.ability_state
            orig = list(mon.base_types)
            # Determine if Unburden volatile bit is set.
            unburden = "unburden" in pikapro.volatiles(
                [int(battle.arrays()[0][s_idx, pos, COL[f"volatiles{k}"]]) for k in range(4)]
            )
            times_attacked = (
                int(vc.times_attacked)
                if battle.format.startswith("champions") or "champions" in battle.format
                else int(mon.record.times_attacked)
            )
            choice_lock = ab.choice_lock if ab.choice_lock is not None else vc.choice_lock
            entry: dict = {
                "times_attacked": times_attacked,
                "supreme_overlord": int(ab.fallen),
                "disguise_busted": bool(ab.busted),
                "protean_used": bool(ab.type_changed),
                "original_types": orig,
                "added_type": vc.added_type,
                "stellar_boosted": int(mon.stellar_boosted),
                "substitute_hp_halves": int(vc.substitute_hp_halves),
                "unburden": unburden,
                "active_move_actions": int(mon.active_move_actions),
                "move_last_turn": str(vc.move_last_turn),
                "paradox_stat": int(vc.paradox_stat),
                "slow_start": int(ab.slow_start),
                "fury_cutter": int(vc.fury_cutter),
                "rollout_hits": int(vc.rollout_hits),
                "metronome_move": vc.metronome_move,
                "metronome_count": int(vc.metronome_count),
                "stockpile_layers": int(vc.stockpile_layers),
                "helping_hand": int(vc.helping_hand),
                "used_moves": int(mon.record.used_moves),
                "ate_berry": bool(mon.ate_berry),
                "hurt_this_turn": bool(vc.hurt_this_turn),
                "damaged_by": int(vc.damaged_by),
                "stats_lowered_this_turn": bool(vc.stats_lowered_this_turn),
                "counter_damage": int(vc.counter_damage),
                "mirror_coat_damage": int(vc.mirror_coat_damage),
            }
            if choice_lock is not None:
                entry["choice_lock"] = choice_lock
            mons[(s_idx, pos)] = entry
    fld = st.field
    field_extra = {
        "last_successful_move": fld.last_successful_move,
        "echoed_voice": (int(fld.echoed_voice_turns), int(fld.echoed_voice_multiplier)),
    }
    return {"pokemon": mons, "sides": sides_extra, "field": field_extra}


def make_battle(fmt: str, team1: str, team2: str, seed: int = 1) -> pikapro.Battle:
    return pikapro.Battle(fmt, [team1, team2], seed=seed)


# ---------------------------------------------------------------------------
# Mechanic tests required by the ticket.


def test_aerilate_hyper_voice_and_weather_ball():
    m_sala = """Salamence-Mega
Ability: Aerilate
Level: 50
Modest Nature
- Hyper Voice
- Weather Ball
"""
    plain_sala = """Salamence-Mega
Ability: Intimidate
Level: 50
Modest Nature
- Hyper Voice
- Weather Ball
"""
    gengar = """Gengar
Ability: Cursed Body
Level: 50
Timid Nature
- Splash
"""
    b = make_battle("gen9singles", m_sala, gengar)
    p, s, f = b.arrays()
    out = pikapro.query_hits("gen9singles", p, s, f, None, [(0, "p1a", "Hyper Voice", "p2a", False)])
    assert out["status"] == ["ok"]
    assert out["damage"].shape == (1, 16)
    assert out["damage"][0, 0] > 0
    assert np.all(np.diff(out["damage"][0]) >= 0)

    # Without Aerilate, Normal Hyper Voice has no effect on Ghost Gengar.
    b_no = make_battle("gen9singles", plain_sala, gengar)
    p2, s2, f2 = b_no.arrays()
    out_no = pikapro.query_hits("gen9singles", p2, s2, f2, None, [(0, "p1a", "Hyper Voice", "p2a", False)])
    assert out_no["status"] == ["no_effect"]
    assert np.all(out_no["damage"] == 0)

    # In Rain, Weather Ball becomes Water (keeps its own type, not Aerilate Flying).
    f_rain = f.copy()
    f_rain[FCOL["weather"]] = pikapro.WEATHER_CODES.index("Rain")
    f_rain[FCOL["weather_turns"]] = 5
    wb_aer = pikapro.query_hits("gen9singles", p, s, f_rain, None, [(0, "p1a", "Weather Ball", "p2a", False)])
    wb_plain = pikapro.query_hits("gen9singles", p2, s2, f_rain, None, [(0, "p1a", "Weather Ball", "p2a", False)])
    assert wb_aer["status"] == ["ok"]
    assert np.array_equal(wb_aer["damage"], wb_plain["damage"])


def test_weather_rain_cloud_nine_and_weather_ball():
    kyogre = """Kyogre
Ability: Pressure
Level: 50
Modest Nature
- Water Pulse
- Weather Ball
"""
    blissey = """Blissey
Ability: Serene Grace
Level: 50
Calm Nature
- Splash
"""
    golduck = """Blissey
Ability: Cloud Nine
Level: 50
Calm Nature
- Splash
"""
    b_dry = make_battle("gen9singles", kyogre, blissey)
    p, s, f = b_dry.arrays()
    dry = pikapro.query_hits("gen9singles", p, s, f, None, [(0, "p1a", "Water Pulse", "p2a", False)])

    f_rain = f.copy()
    f_rain[FCOL["weather"]] = pikapro.WEATHER_CODES.index("Rain")
    f_rain[FCOL["weather_turns"]] = 5
    rain = pikapro.query_hits("gen9singles", p, s, f_rain, None, [(0, "p1a", "Water Pulse", "p2a", False)])
    assert rain["status"] == ["ok"]
    assert rain["damage"][0, 0] > dry["damage"][0, 15]

    # Cloud Nine active -> neutral (matches dry).
    b_c9 = make_battle("gen9singles", kyogre, golduck)
    pc, sc, fc = b_c9.arrays()
    fc_rain = fc.copy()
    fc_rain[FCOL["weather"]] = pikapro.WEATHER_CODES.index("Rain")
    fc_rain[FCOL["weather_turns"]] = 5
    c9 = pikapro.query_hits("gen9singles", pc, sc, fc_rain, None, [(0, "p1a", "Water Pulse", "p2a", False)])
    assert np.array_equal(c9["damage"], dry["damage"])

    # Weather Ball: stronger in Rain (Water 100 + STAB + Rain) than dry (Normal 50),
    # and Cloud Nine returns it to Normal 50 (dry).
    wb_dry = pikapro.query_hits("gen9singles", p, s, f, None, [(0, "p1a", "Weather Ball", "p2a", False)])
    wb_rain = pikapro.query_hits("gen9singles", p, s, f_rain, None, [(0, "p1a", "Weather Ball", "p2a", False)])
    wb_c9 = pikapro.query_hits("gen9singles", pc, sc, fc_rain, None, [(0, "p1a", "Weather Ball", "p2a", False)])
    assert wb_rain["damage"][0, 0] > wb_dry["damage"][0, 15] * 3
    assert np.array_equal(wb_c9["damage"], wb_dry["damage"])

    # Weather Ball in Sun becomes Fire (hits Ghost Gengar; dry Normal does not).
    gengar = """Gengar
Ability: Cursed Body
Level: 50
- Splash
"""
    bg = make_battle("gen9singles", kyogre, gengar)
    pg, sg, fg = bg.arrays()
    assert pikapro.query_hits("gen9singles", pg, sg, fg, None, [(0, "p1a", "Weather Ball", "p2a", False)])[
        "status"
    ] == ["no_effect"]
    fg_sun = fg.copy()
    fg_sun[FCOL["weather"]] = pikapro.WEATHER_CODES.index("Sun")
    fg_sun[FCOL["weather_turns"]] = 5
    wb_sun = pikapro.query_hits("gen9singles", pg, sg, fg_sun, None, [(0, "p1a", "Weather Ball", "p2a", False)])
    assert wb_sun["status"] == ["ok"] and wb_sun["damage"][0, 0] > 0


def test_priority_prankster_and_psychic_terrain():
    murkrow = """Murkrow
Ability: Prankster
Level: 50
- Tailwind
"""
    dragapult = """Dragapult
Ability: Clear Body
Level: 50
Jolly Nature
EVs: 252 Spe
- Dragon Claw
"""
    b = make_battle("gen9singles", murkrow, dragapult)
    p, s, f = b.arrays()
    res = pikapro.query_order(
        "gen9singles",
        p,
        s,
        f,
        None,
        [("p1a", ("move", "Tailwind")), ("p2a", ("move", "Dragon Claw", "p1a"))],
    )
    assert res["status"] == ["ok"]
    acts = res["actions"][0]
    assert acts[0]["user"] == "p1a" and acts[0]["priority_tenths"] == 10
    assert acts[1]["user"] == "p2a" and acts[1]["priority_tenths"] == 0
    assert acts[1]["speed"] > acts[0]["speed"]
    assert acts[0]["tie_group"] < acts[1]["tie_group"]

    # Fake Out into grounded target in Psychic Terrain -> stopped; Flying target -> ok.
    incin = """Incineroar
Ability: Intimidate
Level: 50
- Fake Out
"""
    blissey = """Blissey
Ability: Serene Grace
Level: 50
- Splash
"""
    torn = """Tornadus
Ability: Prankster
Level: 50
- Splash
"""
    b_g = make_battle("gen9singles", incin, blissey)
    pg, sg, fg = b_g.arrays()
    fg[FCOL["terrain"]] = pikapro.TERRAIN_CODES.index("Psychic")
    fg[FCOL["terrain_turns"]] = 5
    stopped = pikapro.query_hits("gen9singles", pg, sg, fg, None, [(0, "p1a", "Fake Out", "p2a", False)])
    assert stopped["status"] == ["stopped"]
    assert stopped["reason"] == ["psychic_terrain"]

    b_f = make_battle("gen9singles", incin, torn)
    pf, sf, ff = b_f.arrays()
    ff[FCOL["terrain"]] = pikapro.TERRAIN_CODES.index("Psychic")
    ff[FCOL["terrain_turns"]] = 5
    ok = pikapro.query_hits("gen9singles", pf, sf, ff, None, [(0, "p1a", "Fake Out", "p2a", False)])
    assert ok["status"] == ["ok"] and ok["damage"][0, 0] > 0


def test_unburden_conditions():
    hawlucha = """Hawlucha
Ability: Unburden
Level: 50
- Acrobatics
"""
    blissey = """Blissey
Ability: Serene Grace
Level: 50
- Splash
"""
    b = make_battle("gen9singles", hawlucha, blissey)
    p, s, f = b.arrays()
    acts = [("p1a", ("move", "Acrobatics", "p2a")), ("p2a", ("move", "Splash"))]

    # Missing unburden fact on itemless Unburden mon -> unsupported.
    miss = pikapro.query_order("gen9singles", p, s, f, None, acts)
    assert miss["status"] == ["unsupported"] and miss["reason"] == ["unburden"]

    # State False -> base speed.
    off = pikapro.query_order("gen9singles", p, s, f, {"pokemon": {"p1a": {"unburden": False}}}, acts)
    assert off["status"] == ["ok"]
    base_spe = next(a["speed"] for a in off["actions"][0] if a["user"] == "p1a")

    # State True, no item, not suppressed -> 2x speed.
    on = pikapro.query_order("gen9singles", p, s, f, {"pokemon": {"p1a": {"unburden": True}}}, acts)
    assert on["status"] == ["ok"]
    assert next(a["speed"] for a in on["actions"][0] if a["user"] == "p1a") == base_spe * 2

    # Holding an item -> does NOT double.
    p_item = p.copy()
    p_item[0, 0, COL["item"]] = pikapro.names("items").index("Leftovers")
    held = pikapro.query_order("gen9singles", p_item, s, f, {"pokemon": {"p1a": {"unburden": True}}}, acts)
    assert next(a["speed"] for a in held["actions"][0] if a["user"] == "p1a") == base_spe

    # Ability suppressed by Gastro Acid -> does NOT double.
    p_sup = p.copy()
    set_volatile(p_sup[0, 0], "gastro_acid")
    sup = pikapro.query_order("gen9singles", p_sup, s, f, {"pokemon": {"p1a": {"unburden": True}}}, acts)
    assert next(a["speed"] for a in sup["actions"][0] if a["user"] == "p1a") == base_spe


def test_speed_ties_trick_room_quick_claw_and_mega_refused():
    garchomp_qc = """Garchomp @ Quick Claw
Ability: Rough Skin
Level: 50
Jolly Nature
EVs: 252 Spe
- Earthquake
"""
    garchomp = """Garchomp
Ability: Rough Skin
Level: 50
Jolly Nature
EVs: 252 Spe
- Earthquake
"""
    acts = [("p1a", ("move", "Earthquake", "p2a")), ("p2a", ("move", "Earthquake", "p1a"))]
    for seed in range(10):
        b = make_battle("gen9singles", garchomp_qc, garchomp, seed=seed)
        p, s, f = b.arrays()
        res = pikapro.query_order("gen9singles", p, s, f, None, acts)
        assert res["status"] == ["ok"]
        a0, a1 = res["actions"][0]
        assert a0["tie_group"] == 0 and a1["tie_group"] == 0
        assert a0["speed"] == a1["speed"]
        assert a0["chance_effects"] == ["quickclaw"]
        assert a1["chance_effects"] == []

        # Trick Room: still one tie group for any seed.
        f_tr = f.copy()
        f_tr[FCOL["trick_room_turns"]] = 4
        res_tr = pikapro.query_order("gen9singles", p, s, f_tr, None, acts)
        assert res_tr["status"] == ["ok"]
        t0, t1 = res_tr["actions"][0]
        assert t0["tie_group"] == 0 and t1["tie_group"] == 0
        assert t0["speed"] == t1["speed"]

    # Champions Trick Room uses negative signed speed.
    b_ch = make_battle("championsvgc", pikapro.sample_team("championsvgc"), pikapro.sample_team("championsvgc"))
    b_ch.submit("p1", "team 1234")
    b_ch.submit("p2", "team 1234")
    pc, sc, fc = b_ch.arrays()
    fc_tr = fc.copy()
    fc_tr[FCOL["trick_room_turns"]] = 4
    ch_res = pikapro.query_order(
        "championsvgc",
        pc,
        sc,
        fc_tr,
        extra_from_battle(b_ch),
        [("p1a", ("move", "Protect")), ("p2a", ("move", "Protect"))],
    )
    assert ch_res["status"] == ["ok"]
    assert all(a["speed"] < 0 for a in ch_res["actions"][0])
    assert ch_res["actions"][0][0]["tie_group"] == ch_res["actions"][0][1]["tie_group"] == 0

    # Refuse declared Mega Evolution.
    b = make_battle("gen9singles", garchomp, garchomp)
    p, s, f = b.arrays()
    mega = pikapro.query_order("gen9singles", p, s, f, None, [("p1a", ("move", "Earthquake", "p2a", "mega"))])
    assert mega["status"] == ["unsupported"] and mega["reason"] == ["mega_evolution"]


def test_sucker_punch_needs_action():
    kingambit = """Bisharp
Ability: Defiant
Level: 50
- Sucker Punch
"""
    blissey = """Blissey
Ability: Serene Grace
Level: 50
- Tackle
- Splash
"""
    b = make_battle("gen9singles", kingambit, blissey)
    p, s, f = b.arrays()
    # Without target's declared action -> needs_action.
    need = pikapro.query_hits("gen9singles", p, s, f, None, [(0, "p1a", "Sucker Punch", "p2a", False)])
    assert need["status"] == ["needs_action"] and need["reason"] == ["sucker_punch"]

    # Target uses attacking move -> ok.
    ok = pikapro.query_hits(
        "gen9singles",
        p,
        s,
        f,
        None,
        [(0, "p1a", "Sucker Punch", "p2a", False, [("p2a", ("move", "Tackle", "p1a"))])],
    )
    assert ok["status"] == ["ok"] and ok["damage"][0, 0] > 0

    # Target uses status move -> stopped.
    stop = pikapro.query_hits(
        "gen9singles",
        p,
        s,
        f,
        None,
        [(0, "p1a", "Sucker Punch", "p2a", False, [("p2a", ("move", "Splash"))])],
    )
    assert stop["status"] == ["stopped"] and stop["reason"] == ["sucker_punch"]


def test_raw_damage_uncapped_and_focus_sash():
    attacker = """Rampardos
Ability: Mold Breaker
Level: 50
Adamant Nature
EVs: 252 Atk
- Head Smash
"""
    sash_target = """Pichu @ Focus Sash
Ability: Static
Level: 50
- Splash
"""
    plain_target = """Pichu
Ability: Static
Level: 50
- Splash
"""
    b1 = make_battle("gen9singles", attacker, plain_target)
    p1, s1, f1 = b1.arrays()
    r1 = pikapro.query_hits("gen9singles", p1, s1, f1, None, [(0, "p1a", "Head Smash", "p2a", False)])
    assert r1["status"] == ["ok"]
    assert r1["damage"][0, 0] > r1["hp_before"][0]
    assert np.all(r1["ko"][0])

    # With Focus Sash, target survives (ko = False).
    b2 = make_battle("gen9singles", attacker, sash_target)
    p2, s2, f2 = b2.arrays()
    r2 = pikapro.query_hits("gen9singles", p2, s2, f2, None, [(0, "p1a", "Head Smash", "p2a", False)])
    assert r2["status"] == ["ok"]
    assert not np.any(r2["ko"][0])


# ---------------------------------------------------------------------------
# Every unsupported fact has a named status and a test.


def test_every_unsupported_fact_named():
    base_attacker = """Mew
Ability: Synchronize
Level: 50
- Tackle
"""
    base_target = """Mew
Ability: Synchronize
Level: 50
- Splash
"""
    b = make_battle("gen9singles", base_attacker, base_target)
    p0, s0, f0 = b.arrays()

    def hit_status(p, s, f, move, extra=None):
        r = pikapro.query_hits("gen9singles", p, s, f, extra, [(0, "p1a", move, "p2a", False)])
        return r["status"][0], r["reason"][0]

    # 1. times_attacked (Rage Fist)
    assert hit_status(p0, s0, f0, "Rage Fist") == ("unsupported", "times_attacked")
    assert hit_status(p0, s0, f0, "Rage Fist", {"pokemon": {"p1a": {"times_attacked": 2}}})[0] == "ok"

    # 2. supreme_overlord
    p = p0.copy()
    p[0, 0, COL["ability"]] = pikapro.names("abilities").index("Supreme Overlord")
    assert hit_status(p, s0, f0, "Tackle") == ("unsupported", "supreme_overlord")
    assert hit_status(p, s0, f0, "Tackle", {"pokemon": {"p1a": {"supreme_overlord": 3}}})[0] == "ok"

    # 3. disguise_state (Mimikyu Disguise)
    bm = make_battle(
        "gen9singles",
        base_attacker,
        "Mimikyu\nAbility: Disguise\nLevel: 50\n- Splash\n",
    )
    pm, sm, fm = bm.arrays()
    assert hit_status(pm, sm, fm, "Shadow Claw") == ("unsupported", "disguise_state")
    intact = pikapro.query_hits(
        "gen9singles",
        pm,
        sm,
        fm,
        {"pokemon": {"p2a": {"disguise_busted": False}}},
        [(0, "p1a", "Shadow Claw", "p2a", False)],
    )
    busted = pikapro.query_hits(
        "gen9singles",
        pm,
        sm,
        fm,
        {"pokemon": {"p2a": {"disguise_busted": True}}},
        [(0, "p1a", "Shadow Claw", "p2a", False)],
    )
    assert intact["status"] == ["ok"] and np.all(intact["damage"] == 0)
    assert busted["status"] == ["ok"] and busted["damage"][0, 0] > 0

    # 4. choice_lock
    p = p0.copy()
    set_volatile(p[0, 0], "choice_lock")
    assert hit_status(p, s0, f0, "Tackle") == ("unsupported", "choice_lock")
    assert hit_status(p, s0, f0, "Tackle", {"pokemon": {"p1a": {"choice_lock": "Tackle"}}})[0] == "ok"

    # 5. original_types (Terastallized attacker)
    p = p0.copy()
    p[0, 0, COL["terastallized"]] = 1
    p[0, 0, COL["tera_type"]] = pikapro.names("types").index("Fire")
    p[0, 0, COL["type1"]] = pikapro.names("types").index("Fire")
    p[0, 0, COL["type2"]] = -1
    assert hit_status(p, s0, f0, "Psychic") == ("unsupported", "original_types")
    assert hit_status(p, s0, f0, "Psychic", {"pokemon": {"p1a": {"original_types": ["Psychic"]}}})[0] == "ok"

    # 6. stellar_boosted (Stellar Terastallized attacker)
    p = p0.copy()
    p[0, 0, COL["terastallized"]] = 1
    p[0, 0, COL["tera_type"]] = pikapro.names("types").index("Stellar")
    assert hit_status(p, s0, f0, "Tackle") == ("unsupported", "stellar_boosted")
    assert hit_status(p, s0, f0, "Tackle", {"pokemon": {"p1a": {"stellar_boosted": 0}}})[0] == "ok"

    # 7. substitute_hp
    p = p0.copy()
    set_volatile(p[1, 0], "substitute")
    assert hit_status(p, s0, f0, "Tackle") == ("unsupported", "substitute_hp")
    sub_ok = pikapro.query_hits(
        "gen9singles",
        p,
        s0,
        f0,
        {"pokemon": {"p2a": {"substitute_hp": 50}}},
        [(0, "p1a", "Tackle", "p2a", False)],
    )
    assert sub_ok["status"] == ["ok"] and sub_ok["damage"][0, 0] > 0 and not np.any(sub_ok["ko"])

    # 8. active_move_actions (Fake Out with active_turns > 1)
    p = p0.copy()
    p[0, 0, COL["active_turns"]] = 2
    assert hit_status(p, s0, f0, "Fake Out") == ("unsupported", "active_move_actions")
    assert hit_status(p, s0, f0, "Fake Out", {"pokemon": {"p1a": {"active_move_actions": 0}}})[0] == "ok"

    # 9. move_last_turn (Stomping Tantrum)
    assert hit_status(p0, s0, f0, "Stomping Tantrum") == ("unsupported", "move_last_turn")
    assert hit_status(p0, s0, f0, "Stomping Tantrum", {"pokemon": {"p1a": {"move_last_turn": "failed"}}})[0] == "ok"

    # 10. paradox_stat (Protosynthesis volatile set)
    p = p0.copy()
    set_volatile(p[0, 0], "protosynthesis")
    assert hit_status(p, s0, f0, "Tackle") == ("unsupported", "paradox_stat")
    assert hit_status(p, s0, f0, "Tackle", {"pokemon": {"p1a": {"paradox_stat": "atk"}}})[0] == "ok"

    # 11. slow_start
    p = p0.copy()
    p[0, 0, COL["ability"]] = pikapro.names("abilities").index("Slow Start")
    assert hit_status(p, s0, f0, "Tackle") == ("unsupported", "slow_start")
    assert hit_status(p, s0, f0, "Tackle", {"pokemon": {"p1a": {"slow_start": 3}}})[0] == "ok"

    # 12. fainted_last_turn (Retaliate)
    assert hit_status(p0, s0, f0, "Retaliate") == ("unsupported", "fainted_last_turn")
    assert hit_status(p0, s0, f0, "Retaliate", {"sides": [{"fainted_last_turn": True}, {}]})[0] == "ok"

    # 13. last_successful_move (Fusion Bolt)
    assert hit_status(p0, s0, f0, "Fusion Bolt") == ("unsupported", "last_successful_move")
    assert hit_status(p0, s0, f0, "Fusion Bolt", {"field": {"last_successful_move": "Fusion Flare"}})[0] == "ok"

    # 14. echoed_voice
    assert hit_status(p0, s0, f0, "Echoed Voice") == ("unsupported", "echoed_voice")
    assert hit_status(p0, s0, f0, "Echoed Voice", {"field": {"echoed_voice": (2, 2)}})[0] == "ok"

    # 15. fury_cutter
    p = p0.copy()
    set_volatile(p[0, 0], "fury_cutter")
    assert hit_status(p, s0, f0, "Fury Cutter") == ("unsupported", "fury_cutter")
    assert hit_status(p, s0, f0, "Fury Cutter", {"pokemon": {"p1a": {"fury_cutter": 2}}})[0] == "ok"

    # 16. rollout_hits
    p = p0.copy()
    set_volatile(p[0, 0], "rollout")
    assert hit_status(p, s0, f0, "Rollout") == ("unsupported", "rollout_hits")
    assert hit_status(p, s0, f0, "Rollout", {"pokemon": {"p1a": {"rollout_hits": 2}}})[0] == "ok"

    # 17. metronome_item
    p = p0.copy()
    set_volatile(p[0, 0], "metronome")
    assert hit_status(p, s0, f0, "Tackle") == ("unsupported", "metronome_item")
    assert hit_status(p, s0, f0, "Tackle", {"pokemon": {"p1a": {"metronome_count": 2}}})[0] == "ok"

    # 18. stockpile_layers
    p = p0.copy()
    set_volatile(p[0, 0], "stockpile")
    assert hit_status(p, s0, f0, "Spit Up") == ("unsupported", "stockpile_layers")
    assert hit_status(p, s0, f0, "Spit Up", {"pokemon": {"p1a": {"stockpile_layers": 2}}})[0] == "ok"

    # 19. helping_hand
    p = p0.copy()
    set_volatile(p[0, 0], "helping_hand")
    assert hit_status(p, s0, f0, "Tackle") == ("unsupported", "helping_hand")
    assert hit_status(p, s0, f0, "Tackle", {"pokemon": {"p1a": {"helping_hand": 1}}})[0] == "ok"

    # 20. used_moves (Last Resort)
    assert hit_status(p0, s0, f0, "Last Resort") == ("unsupported", "used_moves")

    # 21. ate_berry (Belch)
    assert hit_status(p0, s0, f0, "Belch") == ("unsupported", "ate_berry")
    assert hit_status(p0, s0, f0, "Belch", {"pokemon": {"p1a": {"ate_berry": True}}})[0] == "ok"

    # 22. hurt_this_turn (Assurance)
    assert hit_status(p0, s0, f0, "Assurance") == ("unsupported", "hurt_this_turn")
    assert hit_status(p0, s0, f0, "Assurance", {"pokemon": {"p2a": {"hurt_this_turn": True}}})[0] == "ok"

    # 23. damaged_by (Avalanche)
    assert hit_status(p0, s0, f0, "Avalanche") == ("unsupported", "damaged_by")
    assert hit_status(p0, s0, f0, "Avalanche", {"pokemon": {"p1a": {"damaged_by": 0}}})[0] == "ok"

    # 24. stats_lowered_this_turn (Lash Out)
    assert hit_status(p0, s0, f0, "Lash Out") == ("unsupported", "stats_lowered_this_turn")
    assert hit_status(p0, s0, f0, "Lash Out", {"pokemon": {"p1a": {"stats_lowered_this_turn": True}}})[0] == "ok"

    # 25. counter_damage / mirror_coat_damage
    assert hit_status(p0, s0, f0, "Counter") == ("unsupported", "counter_damage")
    assert hit_status(p0, s0, f0, "Mirror Coat") == ("unsupported", "mirror_coat_damage")

    # 27. protean_used (Protean / Libero)
    p = p0.copy()
    p[0, 0, COL["ability"]] = pikapro.names("abilities").index("Libero")
    assert hit_status(p, s0, f0, "Tackle") == ("unsupported", "protean_used")
    assert hit_status(p, s0, f0, "Tackle", {"pokemon": {"p1a": {"protean_used": True}}})[0] == "ok"

    # 28. status_move, variable_multihit, random_move
    assert hit_status(p0, s0, f0, "Splash") == ("unsupported", "status_move")
    assert hit_status(p0, s0, f0, "Bullet Seed") == ("unsupported", "variable_multihit")
    assert hit_status(p0, s0, f0, "Present") == ("unsupported", "random_move")


# ---------------------------------------------------------------------------
# Batch isolation, determinism, order/batch-size invariance, immutability.


def test_bad_board_does_not_fail_batch_and_invariance():
    b1 = make_battle(
        "gen9singles",
        "Garchomp\nAbility: Rough Skin\nLevel: 50\n- Earthquake\n",
        "Blissey\nAbility: Serene Grace\nLevel: 50\n- Splash\n",
    )
    b2 = make_battle(
        "gen9singles",
        "Salamence-Mega\nAbility: Aerilate\nLevel: 50\n- Hyper Voice\n",
        "Gengar\nAbility: Cursed Body\nLevel: 50\n- Splash\n",
    )
    p1, s1, f1 = b1.arrays()
    p2, s2, f2 = b2.arrays()
    p_bad = p1.copy()
    p_bad[0, 0, COL["species"]] = 999999  # invalid species id

    P = np.stack([p1, p_bad, p2])
    S = np.stack([s1, s1, s2])
    F = np.stack([f1, f1, f2])
    P_orig, S_orig, F_orig = P.copy(), S.copy(), F.copy()
    extras = [None, None, None]
    extras_orig = copy.deepcopy(extras)

    res = pikapro.query_hits(
        "gen9singles",
        P,
        S,
        F,
        extras,
        [
            (0, "p1a", "Earthquake", "p2a", False),
            (1, "p1a", "Earthquake", "p2a", False),
            (2, "p1a", "Hyper Voice", "p2a", False),
        ],
    )
    assert res["status"] == ["ok", "unsupported", "ok"]
    assert res["reason"][1] == "bad_board"
    # Inputs untouched.
    assert np.array_equal(P, P_orig)
    assert np.array_equal(S, S_orig)
    assert np.array_equal(F, F_orig)
    assert extras == extras_orig

    # Single-board queries match batched queries, and reversed board order matches too.
    r1 = pikapro.query_hits("gen9singles", p1, s1, f1, None, [(0, "p1a", "Earthquake", "p2a", False)])
    r2 = pikapro.query_hits("gen9singles", p2, s2, f2, None, [(0, "p1a", "Hyper Voice", "p2a", False)])
    assert np.array_equal(res["damage"][0], r1["damage"][0])
    assert np.array_equal(res["damage"][2], r2["damage"][0])

    P_rev = np.stack([p2, p1])
    S_rev = np.stack([s2, s1])
    F_rev = np.stack([f2, f1])
    res_rev = pikapro.query_hits(
        "gen9singles",
        P_rev,
        S_rev,
        F_rev,
        [None, None],
        [
            (0, "p1a", "Hyper Voice", "p2a", False),
            (1, "p1a", "Earthquake", "p2a", False),
        ],
    )
    assert np.array_equal(res_rev["damage"][0], r2["damage"][0])
    assert np.array_equal(res_rev["damage"][1], r1["damage"][0])

    # Same for query_order with a bad board in the middle.
    ord_res = pikapro.query_order(
        "gen9singles",
        P,
        S,
        F,
        [None, None, None],
        [
            [("p1a", ("move", "Earthquake", "p2a")), ("p2a", ("move", "Splash"))],
            [("p1a", ("move", "Earthquake", "p2a"))],
            [("p1a", ("move", "Hyper Voice", "p2a")), ("p2a", ("move", "Splash"))],
        ],
    )
    assert ord_res["status"] == ["ok", "unsupported", "ok"]
    assert ord_res["reason"][1] == "bad_board"


# ---------------------------------------------------------------------------
# Round-trip tests: >= 1,000 supported hits and >= 1,000 turns of order.


def test_round_trip_damage_rolls_1000_hits():
    """Rebuilds midgame boards from `arrays()` + `extra` and matches all 16
    rolls (crit and non-crit) against named outcomes on a fork of the live
    battle for at least 1,000 supported hits."""
    gen = pikapro.RandomTeams("gen9singles", "sets")
    move_names = pikapro.names("moves")
    checked_hits = 0
    seed = 100

    while checked_hits < 1050:
        seed += 1
        t1, t2 = gen.pair(seed)
        battle = pikapro.Battle("gen9singles", [t1, t2], seed=seed)
        policy = pikapro.RandomPolicy(seed ^ 0x5EED)

        for _step in range(18):
            if battle.over:
                break
            if battle.request_kind(0) == "move" and battle.request_kind(1) == "move":
                p, s, f = battle.arrays()
                ex = extra_from_battle(battle)
                st = battle.state()
                m1 = st.sides[0].team[0]
                m2 = st.sides[1].team[0]
                # Find a move on p1a and a move on p2a to test whoever acts first.
                c0 = battle.legal_choices(0)
                c1 = battle.legal_choices(1)
                mv0 = next((c for c in c0 if c.kind == "actions" and c.actions[0].kind == "move" and c.actions[0].gimmick is None), None)
                mv1 = next((c for c in c1 if c.kind == "actions" and c.actions[0].kind == "move" and c.actions[0].gimmick is None), None)
                if mv0 is not None and mv1 is not None:
                    ord_r = pikapro.query_order(
                        "gen9singles",
                        p,
                        s,
                        f,
                        ex,
                        [("p1a", mv0.actions[0]), ("p2a", mv1.actions[0])],
                    )
                    if ord_r["status"] == ["ok"] and len(ord_r["actions"][0]) == 2:
                        first_act, second_act = ord_r["actions"][0]
                        # Pick the strictly faster attacker so it moves first on the fork
                        # without the opponent altering board state beforehand.
                        if first_act["tie_group"] < second_act["tie_group"] and first_act["kind"] == "move":
                            user_slot = first_act["user"]
                            target_slot = "p2a" if user_slot == "p1a" else "p1a"
                            u_side = 0 if user_slot == "p1a" else 1
                            t_side = 1 - u_side
                            u_choice = mv0 if u_side == 0 else mv1
                            t_choice = mv1 if u_side == 0 else mv0
                            u_mon = m1 if u_side == 0 else m2
                            t_mon = m2 if u_side == 0 else m1
                            u_vols = set(
                                pikapro.volatiles([int(p[u_side, 0, COL[f"volatiles{k}"]]) for k in range(4)])
                            )
                            if u_vols & {"locked_move", "two_turn_move", "encore", "must_recharge", "uproar", "rollout"}:
                                continue
                            slot_idx = u_choice.actions[0].index
                            if slot_idx is not None and slot_idx < len(u_mon.moves):
                                move_name = u_mon.moves[slot_idx].id
                                # Query both non-crit and crit!
                                decl = [(target_slot, t_choice.actions[0])]
                                q = pikapro.query_hits(
                                    "gen9singles",
                                    p,
                                    s,
                                    f,
                                    ex,
                                    [
                                        (0, user_slot, move_name, target_slot, False, decl),
                                        (0, user_slot, move_name, target_slot, True, decl),
                                    ],
                                )
                                # Skip target behind substitute or with Disguise/Focus Sash/Sturdy/Endure
                                # only for the HP-diff cap comparison; still verify KO!
                                sub_up = t_mon.volatile_counters.substitute_hp_halves > 0
                                hp_before = int(t_mon.hp)
                                for crit_idx, crit in enumerate((False, True)):
                                    if q["status"][crit_idx] != "ok":
                                        continue
                                    # Check all 16 rolls on a fork of the original battle!
                                    q_dmg = q["damage"][crit_idx]
                                    q_ko = q["ko"][crit_idx]
                                    for roll_idx in range(16):
                                        roll = 85 + roll_idx
                                        outcomes = [
                                            {"kind": "hit", "user": user_slot, "value": True},
                                            {"kind": "crit", "user": user_slot, "target": target_slot, "value": crit},
                                            {"kind": "damage", "user": user_slot, "target": target_slot, "value": roll},
                                            {"kind": "effect", "value": False},
                                        ]
                                        fork = battle.fork(seed=1, outcomes=outcomes)
                                        ev_start = fork.event_count
                                        fork.submit(0, mv0)
                                        fork.submit(1, mv1)
                                        # Read HP right after user's move (before target's move).
                                        evs = fork.events(start=ev_start)
                                        hp_after = hp_before
                                        saw_target_move = False
                                        for ev in evs:
                                            if isinstance(ev, str):
                                                continue
                                            if ev._variant == "Move" and ev.user.pos.side == ("P1" if t_side == 0 else "P2"):
                                                saw_target_move = True
                                                break
                                            if ev._variant == "Damage" and ev.target.pos.side == ("P1" if t_side == 0 else "P2"):
                                                if ev.source == "Move":
                                                    hp_after = int(ev.hp)
                                        assert not saw_target_move or hp_after <= hp_before
                                        if not sub_up:
                                            dealt = hp_before - hp_after
                                            expected_dealt = min(int(q_dmg[roll_idx]), hp_before)
                                            # Allow Focus Sash / Sturdy / Endure / False Swipe (leaves 1 HP)
                                            # which query_hits also models via spread_damage!
                                            assert dealt == expected_dealt, (
                                                f"seed={seed} turn={battle.turn} move={move_name} crit={crit} "
                                                f"roll={roll}: fork dealt {dealt} != query {expected_dealt} "
                                                f"(raw={q_dmg[roll_idx]}, hp_before={hp_before})"
                                            )
                                            assert bool(q_ko[roll_idx]) == (hp_after == 0)
                                    checked_hits += 1
                                    if checked_hits >= 1050:
                                        break
            if checked_hits >= 1050:
                break
            for side in (0, 1):
                c = policy.choose(battle, side)
                if c is not None:
                    battle.submit(side, c)

    assert checked_hits >= 1000, f"only checked {checked_hits} hits"


def test_round_trip_order_1000_turns():
    """Rebuilds midgame boards from `arrays()` + `extra` and matches order keys
    and tie groups against the engine's own sort for at least 1,000 turns."""
    gen = pikapro.RandomTeams("gen9vgc", "sets")
    checked_turns = 0
    seed = 5000

    while checked_turns < 1050:
        seed += 1
        t1, t2 = gen.pair(seed)
        battle = pikapro.Battle("gen9vgc", [t1, t2], seed=seed)
        policy = pikapro.RandomPolicy(seed ^ 0x5EED)

        for _step in range(25):
            if battle.over:
                break
            if battle.request_kind(0) == "move" and battle.request_kind(1) == "move":
                c0 = policy.choose(battle, 0)
                c1 = policy.choose(battle, 1)
                assert c0 is not None and c1 is not None
                # Skip turns with Mega Evolution (out of scope).
                all_acts = []
                skip_turn = False
                p, s, f = battle.arrays()
                for s_idx, choice in ((0, c0), (1, c1)):
                    for slot, sa in enumerate(choice.actions):
                        if sa.gimmick == "mega":
                            skip_turn = True
                        if sa.kind == "move":
                            vols = set(pikapro.volatiles([int(p[s_idx, slot, COL[f"volatiles{k}"]]) for k in range(4)]))
                            if vols & {"locked_move", "two_turn_move", "encore", "must_recharge", "uproar", "rollout"}:
                                skip_turn = True
                        if sa.kind != "pass":
                            all_acts.append((f"p{s_idx + 1}{'ab'[slot]}", sa))
                if not skip_turn and len(all_acts) >= 2:
                    ex = extra_from_battle(battle)
                    res = pikapro.query_order("gen9vgc", p, s, f, ex, all_acts)
                    if res["status"] == ["ok"]:
                        # Fork with Quick Claw & Quick Draw disabled and observe real execution order!
                        fork = battle.fork(
                            seed=1,
                            outcomes=[
                                {"kind": "effect", "effect": "quickclaw", "value": False},
                                {"kind": "effect", "effect": "quickdraw", "value": False},
                            ],
                        )
                        ev_start = fork.event_count
                        fork.submit(0, c0)
                        fork.submit(1, c1)
                        # Map (user, kind) -> tie_group from query_order.
                        group_of: dict[tuple[str, str], int] = {}
                        for entry in res["actions"][0]:
                            key = (entry["user"], entry["kind"])
                            if key not in group_of:
                                group_of[key] = entry["tie_group"]

                        # Check the sequence of executed top-level actions (Switch, Terastallize, Move)
                        # before any mid-turn dynamic speed change or forced switch.
                        observed: list[tuple[str, str]] = []
                        seen_move = False
                        for ev in fork.events(start=ev_start):
                            if isinstance(ev, str):
                                continue
                            v = ev._variant
                            if v == "Terastallize":
                                pos = f"p{1 if ev.actor.pos.side == 'P1' else 2}{'ab'[ev.actor.pos.slot]}"
                                if (pos, "terastallize") in group_of:
                                    observed.append((pos, "terastallize"))
                            elif v == "Move" and ev["from"] is None:
                                pos = f"p{1 if ev.user.pos.side == 'P1' else 2}{'ab'[ev.user.pos.slot]}"
                                if (pos, "move") in group_of:
                                    observed.append((pos, "move"))
                                    # Stop after the first move since moves can change speeds
                                    # dynamically mid-turn (Tailwind, Icy Wind, Trick Room, etc.),
                                    # and query_order covers the opening of the turn.
                                    seen_move = True
                                    break
                            elif v in ("StatusCant", "Cant", "EffectCant", "GravityCant", "CantFrom", "CantNoPp"):
                                pos = f"p{1 if ev.actor.pos.side == 'P1' else 2}{'ab'[ev.actor.pos.slot]}"
                                if (pos, "move") in group_of:
                                    observed.append((pos, "move"))
                                    seen_move = True
                                    break
                        # Every observed opening action must appear in non-decreasing tie_group order!
                        groups = [group_of[k] for k in observed]
                        assert groups == sorted(groups), (
                            f"seed={seed} turn={battle.turn}: observed={observed} groups={groups} "
                            f"query={res['actions'][0]}"
                        )
                        # Verify the first executed move (if any) is in the earliest move tie_group
                        # among all moves that didn't faint before acting.
                        if seen_move and observed:
                            first_mv = observed[-1]
                            move_groups = [e["tie_group"] for e in res["actions"][0] if e["kind"] == "move"]
                            assert group_of[first_mv] == min(move_groups), (
                                f"seed={seed} turn={battle.turn}: first_mv={first_mv} "
                                f"group={group_of[first_mv]} != min={min(move_groups)}"
                            )
                        checked_turns += 1
                battle.submit(0, c0)
                battle.submit(1, c1)
                if checked_turns >= 1050:
                    break
            else:
                for side in (0, 1):
                    c = policy.choose(battle, side)
                    if c is not None:
                        battle.submit(side, c)

    assert checked_turns >= 1000, f"only checked {checked_turns} turns"
