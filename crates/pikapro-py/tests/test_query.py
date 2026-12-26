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
            vols = set(
                pikapro.volatiles([int(battle.arrays()[0][s_idx, pos, COL[f"volatiles{k}"]]) for k in range(4)])
            )
            unburden = "unburden" in vols
            times_attacked = (
                int(vc.times_attacked)
                if battle.format.startswith("champions") or "champions" in battle.format
                else int(mon.record.times_attacked)
            )
            # `state()` reports a move even when nothing is locked.
            choice_lock = vc.choice_lock if "choice_lock" in vols else ab.choice_lock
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
            entry["choice_lock"] = choice_lock
            entry["pre_tera_types"] = list(vc.types or mon.base_types)
            entry["evs"] = [getattr(mon.evs, k) for k in ("hp", "atk", "def", "spa", "spd", "spe")]
            entry["ivs"] = [getattr(mon.ivs, k) for k in ("hp", "atk", "def", "spa", "spd", "spe")]
            entry["nature"] = mon.nature
            if "transformed" in vols:
                entry["transform_species"] = vc.transform.species
            if "two_turn_move" in vols:
                entry["charge_move"] = vc.charge_move
                loc = int(vc.charge_target_loc)
                if loc:
                    entry["charge_target"] = f"p{(1 - s_idx if loc > 0 else s_idx) + 1}{'ab'[abs(loc) - 1]}"
            if "locked_move" in vols:
                entry["locked_move"] = vc.locked_move_id
            if "encore" in vols:
                entry["encore_move"] = vc.encore_move
            if "disable" in vols:
                entry["disable_move"] = vc.disable_move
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
    assert hit_status(p, s0, f0, "Psychic", {"pokemon": {"p1a": {"original_types": ["Psychic"], "pre_tera_types": ["Psychic"]}}})[0] == "ok"

    # 6. stellar_boosted (Stellar Terastallized attacker)
    p = p0.copy()
    p[0, 0, COL["terastallized"]] = 1
    p[0, 0, COL["tera_type"]] = pikapro.names("types").index("Stellar")
    assert hit_status(p, s0, f0, "Tackle") == ("unsupported", "stellar_boosted")
    assert hit_status(p, s0, f0, "Tackle", {"pokemon": {"p1a": {"stellar_boosted": 0, "pre_tera_types": ["Psychic"]}}})[0] == "ok"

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


def slot_of(pos) -> str:
    return f"p{1 if pos.side == 'P1' else 2}{'ab'[pos.slot]}"


def fork_hit(battle, choices, user: str, target: str, crit: bool, roll: int) -> int:
    """Plays the turn on a fork with named outcomes and returns the target's HP
    after the user's move (the user must move first)."""
    fork = battle.fork(
        seed=1,
        outcomes=[
            {"kind": "hit", "user": user, "value": True},
            {"kind": "crit", "user": user, "target": target, "value": crit},
            {"kind": "damage", "user": user, "target": target, "value": roll},
            {"kind": "effect", "value": False},
        ],
    )
    st = battle.state()
    hp = int(st.sides[int(target[1]) - 1].team["ab".index(target[2])].hp)
    start = fork.event_count
    fork.submit(0, choices[0])
    fork.submit(1, choices[1])
    moved = False
    for ev in fork.events(start=start):
        if isinstance(ev, str):
            continue
        if ev._variant == "Move" and ev["from"] in (None, "LockedMove"):
            if moved:
                break
            moved = slot_of(ev.user.pos) == user
        elif moved and ev._variant == "Damage" and slot_of(ev.target.pos) == target and ev.source == "Move":
            hp = int(ev.hp)
    return hp


def assert_matches_fork(battle, choices, user, target, crit, result, row) -> None:
    hp_before = int(result["hp_before"][row])
    for i in range(16):
        raw, ko = int(result["damage"][row, i]), bool(result["ko"][row, i])
        hp = fork_hit(battle, choices, user, target, crit, 85 + i)
        context = f"turn={battle.turn} {user}->{target} crit={crit} roll={85 + i} raw={raw} hp={hp_before}->{hp}"
        assert ko == (hp == 0), context
        # Focus Sash and Sturdy leave 1 HP from a hit that would faint.
        assert hp_before - hp == min(raw, hp_before) or (hp == 1 and raw >= hp_before), context


def plain_choice(battle, side: int, rng):
    """A random choice of moves only, without a gimmick."""
    choices = [
        c
        for c in battle.legal_choices(side)
        if c.kind == "actions" and all(a.kind in ("move", "pass") and a.gimmick is None for a in c.actions)
    ]
    return choices[rng.integers(len(choices))] if choices else None


def test_round_trip_damage_rolls_1000_hits():
    """Rebuilds midgame boards from `arrays()` + `extra` and matches all 16
    rolls (crit and non-crit) against named outcomes on a fork of the live
    battle for at least 1,000 supported hits, in singles and doubles."""
    checked = {}
    for fmt, wanted in (("gen9singles", 700), ("gen9vgc", 350)):
        gen = pikapro.RandomTeams(fmt, "sets")
        rng = np.random.default_rng(7)
        count, seed = 0, 100
        while count < wanted:
            seed += 1
            assert seed < 2000, f"{fmt}: only {count} hits"
            battle = pikapro.Battle(fmt, list(gen.pair(seed)), seed=seed)
            policy = pikapro.RandomPolicy(seed ^ 0x5EED)
            for _step in range(18):
                if battle.over or count >= wanted:
                    break
                if battle.request_kind(0) == "move" and battle.request_kind(1) == "move":
                    count += round_trip_hits(battle, rng)
                for side in (0, 1):
                    c = policy.choose(battle, side)
                    if c is not None:
                        battle.submit(side, c)
        checked[fmt] = count
    assert sum(checked.values()) >= 1000, checked


def round_trip_hits(battle, rng) -> int:
    """Queries the first mover of a random turn; returns the supported hits matched."""
    choices = [plain_choice(battle, 0, rng), plain_choice(battle, 1, rng)]
    if None in choices:
        return 0
    p, s, f = battle.arrays()
    ex = extra_from_battle(battle)
    st = battle.state()
    actions = [
        (f"p{side + 1}{'ab'[slot]}", a)
        for side in (0, 1)
        for slot, a in enumerate(choices[side].actions)
        if a.kind == "move"
    ]
    order = pikapro.query_order(battle.format, p, s, f, ex, actions)
    if order["status"] != ["ok"]:
        return 0
    moves = [e for e in order["actions"][0] if e["kind"] == "move"]
    if not moves or any(e["tie_group"] == moves[0]["tie_group"] for e in moves[1:]):
        return 0
    if any(e["kind"] != "move" for e in order["actions"][0]):
        return 0
    user = moves[0]["user"]
    action = dict(actions)[user]
    side, slot = int(user[1]) - 1, "ab".index(user[2])
    mon = st.sides[side].team[slot]
    if action.index >= len(mon.moves):
        return 0
    move = mon.moves[action.index].id
    foes = "p2" if side == 0 else "p1"
    if action.target is None:
        living = [i for i, m in enumerate(st.sides[1 - side].team[: 2 if "vgc" in battle.format else 1]) if m.hp > 0]
        if not living:
            return 0
        target = foes + "ab"[living[0]]
    elif action.target > 0:
        target = foes + "ab"[action.target - 1]
    else:
        target = f"p{side + 1}" + "ab"[-action.target - 1]
    t_mon = st.sides[int(target[1]) - 1].team["ab".index(target[2])]
    if t_mon.hp == 0 or target == user or t_mon.volatile_counters.substitute_hp_halves > 0:
        return 0
    others = [(u, a) for u, a in actions if u != user]
    result = pikapro.query_hits(
        battle.format, p, s, f, ex, [(0, user, move, target, crit, others) for crit in (False, True)]
    )
    count = 0
    for row, crit in enumerate((False, True)):
        status = result["status"][row]
        if status == "ok":
            assert_matches_fork(battle, choices, user, target, crit, result, row)
            count += 1
        elif status in ("no_effect", "stopped"):
            assert fork_hit(battle, choices, user, target, crit, 100) == int(result["hp_before"][row]), (
                f"{move}: {status} {result['reason'][row]}"
            )
    return count


def solo(species: str, ability: str, *moves: str) -> str:
    return f"{species}\nAbility: {ability}\nLevel: 50\n" + "".join(f"- {m}\n" for m in moves)


def first_turn(user_set: str, target_set: str, fmt: str = "gen9singles"):
    """A one-on-one battle after one Splash turn, with its board."""
    battle = make_battle(fmt, user_set, target_set)
    for side in (0, 1):
        battle.submit(side, "move splash")
    return battle, battle.arrays(), extra_from_battle(battle)


def check_against_fork(battle, board, ex, move: str, reply: str, status: str = "ok"):
    """Queries p1a's `move` with p2a declaring `reply`, and compares with the fork."""
    result = pikapro.query_hits(
        battle.format, *board, ex, [(0, "p1a", move, "p2a", False, [("p2a", ("move", reply, "p1a"))])]
    )
    assert result["status"] == [status], result["reason"]
    choices = (f"move {pikapro.to_id(move)}", f"move {pikapro.to_id(reply)}")
    if status == "ok":
        assert_matches_fork(battle, choices, "p1a", "p2a", False, result, 0)
    return result


def test_sucker_punch_into_a_faster_action():
    battle, board, ex = first_turn(
        solo("Honchkrow", "Insomnia", "Sucker Punch", "Splash"),
        solo("Blissey", "Serene Grace", "Extreme Speed", "Tackle", "Splash"),
    )
    early = check_against_fork(battle, board, ex, "Sucker Punch", "Extreme Speed", "stopped")
    assert early["reason"] == ["sucker_punch"]
    check_against_fork(battle, board, ex, "Sucker Punch", "Tackle")


def test_payback_doubles_only_after_the_target_moved():
    battle, board, ex = first_turn(
        solo("Snorlax", "Thick Fat", "Payback", "Splash"),
        solo("Dragapult", "Infiltrator", "Tackle", "Splash"),
    )
    after = check_against_fork(battle, board, ex, "Payback", "Tackle")

    battle, board, ex = first_turn(
        solo("Dragapult", "Infiltrator", "Payback", "Splash"),
        solo("Snorlax", "Thick Fat", "Tackle", "Splash"),
    )
    before = check_against_fork(battle, board, ex, "Payback", "Tackle")
    assert after["damage"][0, 0] > 0 and before["damage"][0, 0] > 0


def test_analytic_follows_the_order():
    battle, board, ex = first_turn(
        solo("Magnezone", "Analytic", "Thunderbolt", "Splash"),
        solo("Blissey", "Serene Grace", "Quick Attack", "Splash"),
    )
    need = pikapro.query_hits(battle.format, *board, ex, [(0, "p1a", "Thunderbolt", "p2a", False)])
    assert need["status"] == ["needs_action"] and need["reason"] == ["analytic"]
    boosted = check_against_fork(battle, board, ex, "Thunderbolt", "Quick Attack")
    # Blissey is the slower of the two, so only Quick Attack gets ahead of Magnezone.
    plain = check_against_fork(battle, board, ex, "Thunderbolt", "Splash")
    assert np.all(boosted["damage"] >= plain["damage"])


def test_round_is_boosted_after_an_allys_round():
    fast = solo("Jolteon", "Volt Absorb", "Round", "Splash")
    slow = solo("Sylveon", "Cute Charm", "Round", "Splash")
    wall = solo("Blissey", "Serene Grace", "Splash")
    battle = make_battle("gen9doubles", slow + "\n" + fast, wall + "\n" + wall)
    for side in (0, 1):
        battle.submit(side, "move splash, move splash")
    board, ex = battle.arrays(), extra_from_battle(battle)
    foes = [("p2a", ("move", "Splash")), ("p2b", ("move", "Splash"))]
    missing = pikapro.query_hits(battle.format, *board, ex, [(0, "p1a", "Round", "p2a", False)])
    assert missing["status"] == ["needs_action"] and missing["reason"] == ["round"]
    result = pikapro.query_hits(
        battle.format, *board, ex, [(0, "p1a", "Round", "p2a", False, [("p1b", ("move", "Round", "p2b")), *foes])]
    )
    assert result["status"] == ["ok"], result["reason"]
    alone = pikapro.query_hits(
        battle.format, *board, ex, [(0, "p1a", "Round", "p2a", False, [("p1b", ("move", "Splash")), *foes])]
    )
    assert result["damage"][0, 0] > alone["damage"][0, 0]
    # The ally moves first and Round goes to the other foe, so its draws don't matter.
    fork = battle.fork(
        seed=1,
        outcomes=[
            {"kind": "crit", "user": "p1a", "target": "p2a", "value": False},
            {"kind": "damage", "user": "p1a", "target": "p2a", "value": 85},
        ],
    )
    before = int(battle.state().sides[1].team[0].hp)
    fork.submit(0, "move round 1, move round 2")
    fork.submit(1, "move splash, move splash")
    assert before - int(fork.state().sides[1].team[0].hp) == int(result["damage"][0, 0])


def test_declared_actions_that_cannot_be_judged_are_refused():
    def reason(user_set, target_set, move, reply, fmt="gen9singles"):
        battle, board, ex = first_turn(user_set, target_set, fmt)
        out = pikapro.query_hits(fmt, *board, ex, [(0, "p1a", move, "p2a", False, [("p2a", reply)])])
        assert out["status"] == ["unsupported"], (out["status"], out["reason"])
        assert np.all(out["damage"] == 0)
        return out["reason"][0]

    snorlax = solo("Snorlax", "Thick Fat", "Payback", "Tackle", "Avalanche", "Splash")
    blissey = solo("Blissey", "Serene Grace", "Protect", "Tackle", "Splash")
    assert reason(snorlax, snorlax, "Payback", ("move", "Tackle", "p1a")) == "speed_tie"
    assert reason(snorlax, blissey, "Tackle", ("move", "Protect")) == "earlier_action"
    assert reason(snorlax, blissey, "Avalanche", ("move", "Tackle", "p1a")) == "earlier_action"
    assert reason(snorlax, blissey, "Tackle", ("move", "Splash", None, "terastallize")) == "terastallize"
    assert reason(snorlax, blissey, "Tackle", ("switch", 1)) == "switch"
    claw = solo("Blissey", "Serene Grace", "Tackle", "Splash").replace("Blissey", "Blissey @ Quick Claw")
    fast = solo("Dragapult", "Infiltrator", "Payback", "Splash")
    assert reason(fast, claw, "Payback", ("move", "Tackle", "p1a")) == "order_chance"


def charging_turn(move: str, user: str = "Dragonite"):
    """p1a has just started `move` against a Blissey that used Splash."""
    battle = make_battle(
        "gen9singles",
        solo(user, "Inner Focus", move, "Splash"),
        solo("Blissey", "Serene Grace", "Thunderbolt", "Surf", "Earthquake", "Splash"),
    )
    battle.submit(0, f"move {pikapro.to_id(move)}")
    battle.submit(1, "move splash")
    return battle, battle.arrays(), extra_from_battle(battle)


def without(ex: dict, fact: str) -> dict:
    mons = {k: {f: v for f, v in d.items() if f != fact} for k, d in ex["pokemon"].items()}
    return {**ex, "pokemon": mons}


@pytest.mark.parametrize(
    "charging, reaches",
    [("Fly", {}), ("Dig", {"Earthquake"}), ("Dive", {"Surf"}), ("Solar Beam", {"Thunderbolt", "Surf", "Earthquake"})],
)
def test_two_turn_target(charging, reaches):
    # Snorlax is slower than Blissey, so it is still charging when hit.
    battle, board, ex = charging_turn(charging, "Snorlax")
    for move in ("Thunderbolt", "Surf", "Earthquake"):
        hit = [(0, "p2a", move, "p1a", False, [("p1a", ("move", charging, "p2a"))])]
        missing = pikapro.query_hits(battle.format, *board, without(ex, "charge_move"), hit)
        assert missing["status"] == ["unsupported"] and missing["reason"] == ["charge_move"]
        result = pikapro.query_hits(battle.format, *board, ex, hit)
        if move not in reaches:
            assert result["status"] == ["stopped"] and result["reason"] == ["invulnerable"], (move, result["reason"])
        else:
            assert result["status"] == ["ok"], (move, result["reason"])
        dealt = fork_damage(battle, "p2a", "p1a", (f"move {pikapro.to_id(charging)}", f"move {pikapro.to_id(move)}"))
        assert dealt == int(result["damage"][0, 0]), move


def fork_damage(battle, user: str, target: str, choices) -> int:
    """The damage `user`'s move does to `target` at roll 85 on a fork."""
    hp = int(battle.state().sides[int(target[1]) - 1].team[0].hp)
    return hp - fork_hit(battle, choices, user, target, False, 85)


def test_charging_target_that_lands_first():
    battle, board, ex = charging_turn("Fly")
    undeclared = pikapro.query_hits(battle.format, *board, ex, [(0, "p2a", "Thunderbolt", "p1a", False)])
    assert undeclared["status"] == ["needs_action"] and undeclared["reason"] == ["semi_invulnerable"]
    hit = [(0, "p2a", "Thunderbolt", "p1a", False, [("p1a", ("move", "Fly", "p2a"))])]
    first = pikapro.query_hits(battle.format, *board, ex, hit)
    assert first["status"] == ["unsupported"] and first["reason"] == ["earlier_action"]


@pytest.mark.parametrize("charging", ["Fly", "Dig", "Solar Beam"])
def test_two_turn_release(charging):
    battle, board, ex = charging_turn(charging)
    reply = [("p2a", ("move", "Splash"))]
    hit = [(0, "p1a", charging, "p2a", False, reply)]
    result = pikapro.query_hits(battle.format, *board, ex, hit)
    assert result["status"] == ["ok"], result["reason"]
    assert_matches_fork(battle, (f"move {pikapro.to_id(charging)}", "move splash"), "p1a", "p2a", False, result, 0)

    other = pikapro.query_hits(battle.format, *board, ex, [(0, "p1a", "Splash", "p2a", False, reply)])
    assert other["status"] == ["unsupported"]
    other = pikapro.query_hits(battle.format, *board, ex, [(0, "p1a", "Tackle", "p2a", False, reply)])
    assert other["reason"] == ["locked_into_other_move"]
    for action in (("move", "Splash"), ("switch", 0)):
        order = pikapro.query_order(battle.format, *board, ex, [("p1a", action)])
        assert order["status"] == ["unsupported"] and order["reason"] == ["locked_into_other_move"]
    locked = pikapro.query_order(battle.format, *board, ex, [("p1a", ("move", charging, "p2a"))])
    assert locked["status"] == ["ok"], locked["reason"]


def test_release_in_doubles_keeps_its_target():
    flyer = solo("Dragonite", "Inner Focus", "Fly", "Splash")
    wall = solo("Blissey", "Serene Grace", "Splash")
    battle = make_battle("gen9doubles", flyer + "\n" + wall, wall + "\n" + wall)
    battle.submit(0, "move fly 2, move splash")
    battle.submit(1, "move splash, move splash")
    board, ex = battle.arrays(), extra_from_battle(battle)
    aimed = pikapro.query_hits(battle.format, *board, ex, [(0, "p1a", "Fly", "p2b", False)])
    assert aimed["status"] == ["ok"], aimed["reason"]
    other = pikapro.query_hits(battle.format, *board, ex, [(0, "p1a", "Fly", "p2a", False)])
    assert other["reason"] == ["locked_into_other_move"]
    missing = pikapro.query_hits(battle.format, *board, without(ex, "charge_target"), [(0, "p1a", "Fly", "p2b", False)])
    assert missing["status"] == ["unsupported"] and missing["reason"] == ["charge_target"]
    # Aimed at an ally that has since fainted, it does not turn to a foe.
    p, sides, f = (array.copy() for array in board)
    p[0, 1, COL["hp"]] = 0
    sides[0, SCOL["active2"]] = -1
    ex["pokemon"][(0, 0)]["charge_target"] = "p1b"
    at_ally = pikapro.query_hits(battle.format, p, sides, f, ex, [(0, "p1a", "Fly", "p2a", False)])
    assert at_ally["reason"] == ["locked_into_other_move"]


def test_lock_on_into_a_charging_target_is_refused():
    battle, (p, s, f), ex = charging_turn("Fly", "Snorlax")
    p = p.copy()
    set_volatile(p[1, 0], "lock_on")
    hit = [(0, "p2a", "Thunderbolt", "p1a", False, [("p1a", ("move", "Fly", "p2a"))])]
    out = pikapro.query_hits(battle.format, p, s, f, ex, hit)
    assert out["status"] == ["unsupported"] and out["reason"] == ["lock_on"]


def test_charge_turn_and_delayed_damage():
    battle = make_battle(
        "gen9singles",
        solo("Dragonite", "Inner Focus", "Fly", "Future Sight"),
        solo("Blissey", "Serene Grace", "Splash"),
    )
    board = battle.arrays()
    out = pikapro.query_hits(
        battle.format,
        *board,
        None,
        [(0, "p1a", "Fly", "p2a", False), (0, "p1a", "Future Sight", "p2a", False)],
    )
    assert out["status"] == ["stopped", "unsupported"]
    assert out["reason"] == ["charging", "delayed_damage"]


@pytest.mark.parametrize("fact, lock", [("encore_move", "Encore"), ("disable_move", "Disable")])
def test_encore_and_disable(fact, lock):
    battle = make_battle(
        "gen9singles",
        solo("Snorlax", "Thick Fat", "Splash", "Crunch"),
        solo("Corviknight", "Pressure", lock, "Splash"),
    )
    first = "Splash" if lock == "Encore" else "Crunch"
    for reply in ("splash", pikapro.to_id(lock)):
        battle.submit(0, f"move {pikapro.to_id(first)}")
        battle.submit(1, f"move {reply}")
    board, ex = battle.arrays(), extra_from_battle(battle)
    hit = [(0, "p1a", "Crunch", "p2a", False)]
    missing = pikapro.query_hits(battle.format, *board, without(ex, fact), hit)
    assert missing["status"] == ["unsupported"] and missing["reason"] == [fact]
    result = pikapro.query_hits(battle.format, *board, ex, hit)
    if lock == "Encore":
        assert result["reason"] == ["locked_into_other_move"]
        order = pikapro.query_order(battle.format, *board, ex, [("p1a", ("move", "Crunch"))])
        assert order["reason"] == ["locked_into_other_move"]
        order = pikapro.query_order(battle.format, *board, without(ex, fact), [("p1a", ("move", "Splash"))])
        assert order["reason"] == [fact]
    else:
        assert result["status"] == ["stopped"] and result["reason"] == ["disabled"]


def test_locked_move_and_recharge():
    battle = make_battle(
        "gen9singles",
        solo("Dragonite", "Inner Focus", "Outrage", "Splash"),
        solo("Corviknight", "Pressure", "Splash"),
    )
    battle.submit(0, "move outrage")
    battle.submit(1, "move splash")
    board, ex = battle.arrays(), extra_from_battle(battle)
    hit = [(0, "p1a", "Outrage", "p2a", False)]
    missing = pikapro.query_hits(battle.format, *board, without(ex, "locked_move"), hit)
    assert missing["reason"] == ["locked_move"]
    result = pikapro.query_hits(battle.format, *board, ex, hit)
    assert result["status"] == ["ok"], result["reason"]
    assert_matches_fork(battle, ("move outrage", "move splash"), "p1a", "p2a", False, result, 0)

    battle = make_battle(
        "gen9singles",
        solo("Snorlax", "Thick Fat", "Payback", "Splash"),
        solo("Dragapult", "Infiltrator", "Hyper Beam", "Splash"),
    )
    battle.submit(0, "move splash")
    battle.submit(1, "move hyperbeam")
    board, ex = battle.arrays(), extra_from_battle(battle)
    for reply in ("pass",), ("move", "Splash"):
        out = pikapro.query_hits(battle.format, *board, ex, [(0, "p1a", "Payback", "p2a", False, [("p2a", reply)])])
        assert out["reason"] == ["must_recharge"], out["status"]
    order = pikapro.query_order(battle.format, *board, ex, [("p2a", ("move", "Splash"))])
    assert order["reason"] == ["must_recharge"]


def test_confused_user():
    battle = make_battle(
        "gen9singles",
        solo("Snorlax", "Thick Fat", "Crunch", "Splash"),
        solo("Dragapult", "Infiltrator", "Confuse Ray", "Splash"),
    )
    battle.submit(0, "move splash")
    battle.submit(1, "move confuseray")
    board, ex = battle.arrays(), extra_from_battle(battle)
    out = pikapro.query_hits(battle.format, *board, ex, [(0, "p1a", "Crunch", "p2a", False)])
    assert out["status"] == ["ok"] and out["damage"][0, 0] > 0, out["reason"]


def gardevoir() -> str:
    return solo("Gardevoir", "Pressure", "Splash")


def rolls_match_forks(battle, move, extra, target: str = "p2a"):
    """p1a's `move` while p2a uses Splash, against the fork."""
    result = pikapro.query_hits(battle.format, *battle.arrays(), extra, [(0, "p1a", move, target, False)])
    assert result["status"] == ["ok"], result["reason"]
    assert_matches_fork(battle, (f"move {pikapro.to_id(move)}", "move splash"), "p1a", target, False, result, 0)
    return result


@pytest.mark.parametrize(
    "species, ability, nature, move",
    [
        ("Aegislash", "Stance Change", "Brave", "Shadow Sneak"),
        ("Aegislash", "Stance Change", "Quiet", "Shadow Ball"),
        ("Cramorant", "Gulp Missile", "Modest", "Surf"),
    ],
)
def test_forme_change_in_the_move_needs_the_spread(species, ability, nature, move):
    attacker = f"{species}\nAbility: {ability}\nLevel: 50\nEVs: 252 SpA\n{nature} Nature\n- {move}\n"
    battle = make_battle("gen9singles", attacker, gardevoir())
    ex = extra_from_battle(battle)
    hit = [(0, "p1a", move, "p2a", False)]
    for fact in ("evs", "ivs", "nature"):
        out = pikapro.query_hits(battle.format, *battle.arrays(), without(ex, fact), hit)
        assert out["status"] == ["unsupported"] and out["reason"] == [fact]
    rolls_match_forks(battle, move, ex)


@pytest.mark.parametrize("tera", ["Water", "Grass"])
def test_types_held_before_terastallizing(tera):
    greninja = f"Greninja\nAbility: Protean\nLevel: 50\nTera Type: {tera}\n- Ice Beam\n- Surf\n- Dark Pulse\n"
    battle = make_battle("gen9singles", greninja, solo("Blissey", "Serene Grace", "Splash"))
    battle.submit(0, "move icebeam")
    battle.submit(1, "move splash")
    battle.submit(0, "move icebeam terastallize")
    battle.submit(1, "move splash")
    ex = extra_from_battle(battle)
    missing = pikapro.query_hits(
        battle.format, *battle.arrays(), without(ex, "pre_tera_types"), [(0, "p1a", "Surf", "p2a", False)]
    )
    assert missing["status"] == ["unsupported"] and missing["reason"] == ["pre_tera_types"]
    for move in ("Surf", "Ice Beam", "Dark Pulse"):
        rolls_match_forks(battle, move, ex)


def test_gorilla_tactics_not_yet_locked():
    battle = make_battle(
        "gen9singles",
        solo("Darmanitan-Galar", "Gorilla Tactics", "Icicle Crash", "Splash"),
        solo("Blissey", "Serene Grace", "Splash"),
    )
    ex = extra_from_battle(battle)
    assert ex["pokemon"][(0, 0)]["choice_lock"] is None
    rolls_match_forks(battle, "Icicle Crash", ex)


@pytest.mark.parametrize("move", ["Struggle", "Outrage"])
def test_random_foe_moves_roll_against_the_queried_foe(move):
    attacker = solo("Dragonite", "Inner Focus", "Outrage", "Splash")
    foe = solo("Corviknight", "Pressure", "Splash")
    battle = make_battle("gen9doubles", attacker + "\n" + foe, foe + "\n" + foe)
    hits = [(0, "p1a", move, target, False) for target in ("p2a", "p2b")]
    out = pikapro.query_hits(battle.format, *battle.arrays(), extra_from_battle(battle), hits)
    assert out["status"] == ["ok", "ok"], out["reason"]
    assert np.all(out["damage"] > 0)
    assert np.array_equal(out["damage"][0], out["damage"][1])


@pytest.mark.parametrize("move", ["Struggle", "Outrage"])
def test_infatuated_user_still_aims_at_the_queried_foe(move):
    """The chance to be stopped by infatuation must not settle the search for
    the queried foe on a run that never aimed at it."""
    attacker = solo("Dragonite", "Inner Focus", "Outrage", "Splash")
    foe = solo("Corviknight", "Pressure", "Splash")
    battle = make_battle("gen9doubles", attacker + "\n" + foe, foe + "\n" + foe)
    hits = [(0, "p1a", move, target, crit) for target in ("p2a", "p2b") for crit in (False, True)]
    pokemon, sides, field = battle.arrays()
    ex = extra_from_battle(battle)
    plain = pikapro.query_hits(battle.format, pokemon, sides, field, ex, hits)
    pokemon = pokemon.copy()
    set_volatile(pokemon[0, 0], "attract")
    out = pikapro.query_hits(battle.format, pokemon, sides, field, ex, hits)
    assert out["status"] == ["ok"] * 4, out["reason"]
    assert np.all(out["damage"] > 0)
    assert np.array_equal(out["damage"], plain["damage"])
    # A user that cannot move at all is stopped, whichever foe is asked about.
    pokemon[0, 0, COL["status"]] = pikapro.STATUS_CODES.index("slp")
    pokemon[0, 0, COL["status_counter"]] = 3
    out = pikapro.query_hits(battle.format, pokemon, sides, field, ex, hits)
    assert out["status"] == ["stopped"] * 4 and out["reason"] == ["asleep"] * 4


def test_added_type_is_needed_when_a_move_gives_one():
    battle = make_battle(
        "gen9singles",
        solo("Gengar", "Cursed Body", "Trick-or-Treat", "Dark Pulse"),
        solo("Blissey", "Serene Grace", "Splash"),
    )
    hit = [(0, "p1a", "Dark Pulse", "p2a", False)]
    ex = extra_from_battle(battle)
    out = pikapro.query_hits(battle.format, *battle.arrays(), without(ex, "added_type"), hit)
    # `None` says there is no added type; leaving the key out does not.
    assert out["status"] == ["unsupported"] and out["reason"] == ["added_type"]
    battle.submit(0, "move trickortreat")
    battle.submit(1, "move splash")
    rolls_match_forks(battle, "Dark Pulse", extra_from_battle(battle))


def test_burned_up_types_are_accepted():
    battle = make_battle(
        "gen9singles",
        solo("Arcanine", "Flash Fire", "Burn Up", "Crunch"),
        solo("Blissey", "Serene Grace", "Splash"),
    )
    battle.submit(0, "move burnup")
    battle.submit(1, "move splash")
    rolls_match_forks(battle, "Crunch", extra_from_battle(battle))


def test_transformed_target_weight():
    battle = make_battle(
        "gen9singles",
        solo("Venusaur", "Overgrow", "Grass Knot", "Splash"),
        solo("Ditto", "Limber", "Transform"),
    )
    battle.submit(0, "move splash")
    battle.submit(1, "move transform")
    ex = extra_from_battle(battle)
    out = pikapro.query_hits(
        battle.format, *battle.arrays(), without(ex, "transform_species"), [(0, "p1a", "Grass Knot", "p2a", False)]
    )
    assert out["status"] == ["unsupported"] and out["reason"] == ["transform_species"]
    result = pikapro.query_hits(battle.format, *battle.arrays(), ex, [(0, "p1a", "Grass Knot", "p2a", False)])
    assert result["status"] == ["ok"], result["reason"]
    assert_matches_fork(battle, ("move grassknot", "move splash"), "p1a", "p2a", False, result, 0)


def test_hit_counts_and_stops_drawn_without_a_name():
    def reason(attacker, target, move, actions=()):
        battle = make_battle("gen9singles", attacker, target)
        out = pikapro.query_hits(
            battle.format, *battle.arrays(), extra_from_battle(battle), [(0, "p1a", move, "p2a", False, list(actions))]
        )
        assert out["status"] == ["unsupported"], (out["status"], out["reason"])
        return out["reason"][0]

    maushold = solo("Maushold", "Technician", "Population Bomb", "Double Kick")
    dice = maushold.replace("Maushold", "Maushold @ Loaded Dice", 1)
    spore = solo("Vileplume", "Effect Spore", "Splash")
    bird = solo("Toucannon", "Keen Eye", "Beak Blast", "Splash")
    assert reason(dice, gardevoir(), "Population Bomb") == "variable_multihit"
    assert reason(maushold, spore, "Population Bomb") == "effect_spore"
    blast = [("p2a", ("move", "Beak Blast", "p1a"))]
    assert reason(maushold, bird, "Double Kick", blast) == "earlier_action"


def test_shell_side_arm_category_tie_is_refused():
    def slowbro(evs: str) -> str:
        return f"Slowbro-Galar\nAbility: Own Tempo\nLevel: 50\nEVs: {evs}\nSerious Nature\n- Shell Side Arm\n"

    mew = solo("Mew", "Fluffy", "Splash")
    hit = [(0, "p1a", "Shell Side Arm", "p2a", False)]
    tied = make_battle("gen9singles", slowbro("4 Atk / 4 SpA"), mew)
    out = pikapro.query_hits(tied.format, *tied.arrays(), None, hit)
    assert out["status"] == ["unsupported"] and out["reason"] == ["category_tie"]
    assert np.all(out["damage"] == 0)
    for evs in ("252 Atk", "252 SpA"):
        battle = make_battle("gen9singles", slowbro(evs), mew)
        rolls_match_forks(battle, "Shell Side Arm", extra_from_battle(battle))


@pytest.mark.parametrize("side, pos, bad", [(0, 0, -1), (0, 0, 6), (1, 0, 16), (1, 1, 255), (0, 1, 0), (1, 1, 0)])
def test_bad_pokemon_ids_are_a_bad_board(side, pos, bad):
    pair = solo("Snorlax", "Thick Fat", "Payback") + "\n" + solo("Blissey", "Serene Grace", "Splash")
    battle = make_battle("gen9doubles", pair, pair)
    good = battle.arrays()
    p, s, f = (np.stack([array, array]) for array in good)
    p[1, side, pos, COL["id"]] = bad
    hits = [(board, "p1a", "Payback", "p2b", False, [("p2b", ("move", "Splash"))]) for board in (0, 1)]
    out = pikapro.query_hits(battle.format, p, s, f, None, hits)
    assert out["status"] == ["ok", "unsupported"] and out["reason"] == ["", "bad_board"]
    actions = [("p1a", ("move", "Payback", "p2a")), ("p1b", ("move", "Splash"))]
    order = pikapro.query_order(battle.format, p, s, f, None, [actions, actions])
    assert order["status"] == ["ok", "unsupported"] and order["reason"] == ["", "bad_board"]


def test_round_trip_order_1000_turns():
    """Rebuilds midgame boards from `arrays()` + `extra` and matches the order
    the engine then plays for at least 1,000 turns. The keys and tie groups are
    compared with the engine's sorted queue in `pikapro::query`'s unit tests."""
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
