//! Integration tests for versioned battle checkpoints (`Battle::checkpoint` /
//! `Battle::from_checkpoint`).

use pikapro::checkpoint::{CHECKPOINT_FORMAT_VERSION, CHECKPOINT_RULES_VERSION, CheckpointError, data_fingerprint};
use pikapro::data::gen9::{moves as m, species as s};
use pikapro::testing::sample_team;
use pikapro::{
    Battle, BattleOptions, BattleRng, Choice, Format, OutcomeKind, OutcomeName, OutcomeValue, PokemonSet, Position,
    Request, Seed, SideId, SlotAction, Team, TeamPreview,
};

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = 0xEDB8_8320 ^ (crc >> 1);
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn fix_crc(buf: &mut [u8]) {
    let n = buf.len();
    let sum = crc32(&buf[..n - 4]);
    buf[n - 4..].copy_from_slice(&sum.to_le_bytes());
}

/// Asserts that `a` and `b` have identical observable state right now.
fn assert_same_snapshot(a: &Battle, b: &Battle, ctx: &str) {
    assert!(a.format().same_rules(b.format()), "{ctx}: format differs");
    assert_eq!(a.seed(), b.seed(), "{ctx}: seed differs");
    assert_eq!(a.turn(), b.turn(), "{ctx}: turn differs");
    assert_eq!(a.is_over(), b.is_over(), "{ctx}: is_over differs");
    assert_eq!(a.result(), b.result(), "{ctx}: result differs");
    assert_eq!(a.state(), b.state(), "{ctx}: BattleState differs");
    assert_eq!(a.events(), b.events(), "{ctx}: events differ");
    for side in SideId::BOTH {
        assert_eq!(a.request(side), b.request(side), "{ctx}: request({side:?}) differs");
        assert_eq!(a.request_data(side), b.request_data(side), "{ctx}: request_data({side:?}) differs");
        let (la, lb) = (a.legal_actions(side), b.legal_actions(side));
        assert_eq!(la.request(), lb.request(), "{ctx}: legal_actions({side:?}).request differs");
        assert_eq!(la.joint(), lb.joint(), "{ctx}: legal_actions({side:?}).joint differs");
        assert_eq!(la.slot(0), lb.slot(0), "{ctx}: legal_actions({side:?}).slot(0) differs");
        assert_eq!(la.slot(1), lb.slot(1), "{ctx}: legal_actions({side:?}).slot(1) differs");
        assert_eq!(a.queued_switch_ins(side), b.queued_switch_ins(side), "{ctx}: queued_switch_ins differs");
    }
    let ra = a.outcome_report();
    let rb = b.outcome_report();
    assert_eq!(ra.len(), rb.len(), "{ctx}: outcome_report len differs");
    for (x, y) in ra.iter().zip(&rb) {
        assert_eq!(x.name, y.name, "{ctx}: outcome_report name differs");
        assert_eq!(x.status, y.status, "{ctx}: outcome_report status differs");
        assert_eq!(x.came_up, y.came_up, "{ctx}: outcome_report came_up differs");
        assert_eq!(x.set, y.set, "{ctx}: outcome_report set differs");
        assert_eq!(x.why, y.why, "{ctx}: outcome_report why differs");
    }
    assert_eq!(a.recorded_outcomes(), b.recorded_outcomes(), "{ctx}: recorded_outcomes differs");
}

/// Plays `a` and `b` in lockstep with identical choices until both finish,
/// checking every step.
fn play_lockstep(a: &mut Battle, b: &mut Battle, policy_seed: u64, ctx: &str) {
    let mut policy = BattleRng::new(Seed::fast(policy_seed));
    assert_same_snapshot(a, b, ctx);
    for step in 0..400 {
        if a.is_over() {
            break;
        }
        for side in SideId::BOTH {
            let la = *a.legal_actions(side);
            let lb = *b.legal_actions(side);
            assert_eq!(la.joint(), lb.joint(), "{ctx} step {step}: legal_actions({side:?})");
            if la.is_waiting() {
                continue;
            }
            let choice = la.sample(&mut policy);
            let pa = a.submit(side, choice).unwrap();
            let pb = b.submit(side, choice).unwrap();
            assert_eq!(pa, pb, "{ctx} step {step}: submit({side:?}) progress");
            assert_same_snapshot(a, b, &format!("{ctx} step {step} after {side:?}"));
        }
    }
    assert!(a.is_over(), "{ctx}: battle did not finish within 400 steps");
    assert_same_snapshot(a, b, &format!("{ctx} final"));
}

#[test]
fn round_trip_across_formats_seeds_and_logging() {
    let formats = [
        Format::gen9_singles(),
        Format::gen9_doubles(),
        Format::gen9_vgc(),
        Format::gen9_ou(),
        Format::champions_vgc(),
        Format::champions_bss(),
    ];
    let seeds = |i: u64| -> [Seed; 3] {
        let mut sodium = [0u8; 32];
        sodium[0] = (i & 0xFF) as u8;
        sodium[1] = ((i >> 8) & 0xFF) as u8;
        sodium[31] = 0xA5;
        [Seed::Fast(1000 + i), Seed::ShowdownGen5([1, 2, (i as u16).wrapping_add(3), 4]), Seed::Sodium(sodium)]
    };

    let mut total = 0usize;
    for format in &formats {
        let team = sample_team(format);
        for log_events in [true, false] {
            for (s_idx, seed) in seeds(total as u64 + 1).into_iter().enumerate() {
                let mut opts = BattleOptions::new(seed);
                if !log_events {
                    opts = opts.without_events();
                } else if s_idx == 1 {
                    opts = opts.with_rng_trace();
                }
                let mut orig = Battle::new(format.clone(), [team.clone(), team.clone()], opts).unwrap();
                let mut policy = BattleRng::new(Seed::fast(9000 + total as u64));

                // Save at team preview (if present) or turn 1 start.
                let cp0 = orig.checkpoint();
                let mut restored0 = Battle::from_checkpoint(&cp0).unwrap();
                let mut orig_copy = orig.clone();
                play_lockstep(
                    &mut orig_copy,
                    &mut restored0,
                    50_000 + total as u64,
                    &format!("{} seed={s_idx} log={log_events} start", format.id),
                );

                // Advance a few turns, save mid-battle (including after one side chose).
                let mut saved_one_side = false;
                for _ in 0..8 {
                    if orig.is_over() {
                        break;
                    }
                    for side in SideId::BOTH {
                        let legal = *orig.legal_actions(side);
                        if legal.is_waiting() {
                            continue;
                        }
                        let choice = legal.sample(&mut policy);
                        let prog = orig.submit(side, choice).unwrap();
                        if !saved_one_side && prog == pikapro::Progress::Waiting {
                            saved_one_side = true;
                            let cp_mid = orig.checkpoint();
                            let mut restored_mid = Battle::from_checkpoint(&cp_mid).unwrap();
                            let mut orig_mid = orig.clone();
                            play_lockstep(
                                &mut orig_mid,
                                &mut restored_mid,
                                60_000 + total as u64,
                                &format!("{} seed={s_idx} log={log_events} one-side-pending", format.id),
                            );
                        }
                    }
                }

                // Save at current point (midgame or finished) and play to completion.
                let cp = orig.checkpoint();
                let mut restored = Battle::from_checkpoint(&cp).unwrap();
                play_lockstep(
                    &mut orig,
                    &mut restored,
                    70_000 + total as u64,
                    &format!("{} seed={s_idx} log={log_events} midgame", format.id),
                );

                // Also checkpoint the finished battle and verify round-trip.
                assert!(orig.is_over());
                let cp_done = orig.checkpoint();
                let restored_done = Battle::from_checkpoint(&cp_done).unwrap();
                assert_same_snapshot(&orig, &restored_done, &format!("{} finished", format.id));

                total += 1;
            }
        }
    }
    assert_eq!(total, 36);
}

#[test]
fn round_trip_mid_turn_forced_switch_and_queue() {
    // U-turn forces a mid-turn switch while the slower opponent's move is still
    // waiting in the action queue!
    let format = Format::gen9_singles();
    let p1 = Team::new(vec![
        PokemonSet::new(s::DRAGAPULT).with_level(50).with_moves(&[m::U_TURN, m::TACKLE]),
        PokemonSet::new(s::SNORLAX).with_level(50).with_moves(&[m::TACKLE]),
    ]);
    let p2 = Team::new(vec![
        PokemonSet::new(s::SNORLAX).with_level(50).with_moves(&[m::TACKLE]),
        PokemonSet::new(s::BLISSEY).with_level(50).with_moves(&[m::TACKLE]),
    ]);
    let mut orig = Battle::new(format, [p1, p2], BattleOptions::new(Seed::fast(42))).unwrap();
    // P1 uses U-turn (index 0), P2 uses Tackle (index 0).
    let mv0 = Choice::single(SlotAction::Move { index: 0, target: None, gimmick: None });
    orig.submit(SideId::P1, mv0).unwrap();
    orig.submit(SideId::P2, mv0).unwrap();

    // P1 must now force-switch mid-turn while P2's Tackle is still queued.
    assert!(matches!(orig.request(SideId::P1), Request::ForceSwitch { .. }));
    assert_eq!(orig.request(SideId::P2), Request::Wait);

    let cp = orig.checkpoint();
    let mut restored = Battle::from_checkpoint(&cp).unwrap();
    play_lockstep(&mut orig, &mut restored, 1234, "mid-turn u-turn force switch");
}

#[test]
fn round_trip_named_outcomes_and_recording() {
    let format = Format::gen9_singles();
    let team = sample_team(&format);
    let mut orig = Battle::new(format, [team.clone(), team], BattleOptions::new(Seed::fast(77))).unwrap();
    orig.record_outcomes(true);
    orig.set_outcomes(vec![
        OutcomeName {
            kind: OutcomeKind::Crit,
            user: Some(Position::new(SideId::P1, 0)),
            target: None,
            move_id: None,
            effect: None,
            hit: None,
            nth: None,
            turn: 1,
            value: OutcomeValue::Happens(true),
        },
        OutcomeName {
            kind: OutcomeKind::Damage,
            user: Some(Position::new(SideId::P1, 0)),
            target: None,
            move_id: None,
            effect: None,
            hit: None,
            nth: None,
            turn: 2,
            value: OutcomeValue::Number(100),
        },
    ]);

    // Checkpoint before turn 1 (both outcomes still pending).
    let cp_before = orig.checkpoint();
    let mut restored_before = Battle::from_checkpoint(&cp_before).unwrap();
    let mut orig_copy = orig.clone();
    play_lockstep(&mut orig_copy, &mut restored_before, 888, "outcomes before turn 1");

    // Advance turn 1 so turn 1's outcome resolves and turn 2's is still pending.
    let mut policy = BattleRng::new(Seed::fast(999));
    for side in SideId::BOTH {
        let choice = orig.legal_actions(side).sample(&mut policy);
        orig.submit(side, choice).unwrap();
    }
    assert!(!orig.recorded_outcomes().is_empty());

    let cp_mid = orig.checkpoint();
    let mut restored_mid = Battle::from_checkpoint(&cp_mid).unwrap();
    play_lockstep(&mut orig, &mut restored_mid, 1001, "outcomes after turn 1");
}

#[test]
fn saving_and_forking_are_independent() {
    let format = Format::champions_vgc();
    let team = sample_team(&format);
    let orig = Battle::new(format, [team.clone(), team], BattleOptions::new(Seed::fast(5))).unwrap();
    let snapshot_before = orig.clone();
    let cp = orig.checkpoint();
    assert_same_snapshot(&orig, &snapshot_before, "saving must not mutate original");

    let mut restored = Battle::from_checkpoint(&cp).unwrap();

    // Forking with a new seed on both produces identical continuations without
    // mutating either parent.
    let mut fork_orig = orig.fork(Seed::fast(9999));
    let mut fork_restored = restored.fork(Seed::fast(9999));
    play_lockstep(&mut fork_orig, &mut fork_restored, 333, "fork(seed) equality");

    assert_same_snapshot(&orig, &snapshot_before, "forking/playing fork must not mutate orig");
    assert_same_snapshot(&restored, &snapshot_before, "forking/playing fork must not mutate restored");

    // Playing restored does not mutate orig.
    let mut policy = BattleRng::new(Seed::fast(444));
    for side in SideId::BOTH {
        let c = restored.legal_actions(side).sample(&mut policy);
        restored.submit(side, c).unwrap();
    }
    assert_same_snapshot(&orig, &snapshot_before, "playing restored must not mutate orig");
    assert_ne!(orig.turn(), restored.turn());
}

#[test]
fn error_categories_are_distinct_and_clear() {
    let format = Format::gen9_singles();
    let team = sample_team(&format);
    let battle = Battle::new(format, [team.clone(), team], BattleOptions::new(Seed::fast(1))).unwrap();
    let cp = battle.checkpoint();
    assert_ne!(data_fingerprint(), 0);

    // 1. Not a checkpoint.
    assert_eq!(Battle::from_checkpoint(b"").unwrap_err(), CheckpointError::NotACheckpoint);
    assert_eq!(Battle::from_checkpoint(b"not a checkpoint").unwrap_err(), CheckpointError::NotACheckpoint);
    let mut wrong_kind = cp.clone();
    wrong_kind[4] = 99;
    fix_crc(&mut wrong_kind);
    assert_eq!(Battle::from_checkpoint(&wrong_kind).unwrap_err(), CheckpointError::NotACheckpoint);

    // 2. Unsupported checkpoint format version.
    let mut wrong_ver = cp.clone();
    let other_ver = CHECKPOINT_FORMAT_VERSION + 1;
    wrong_ver[5..7].copy_from_slice(&other_ver.to_le_bytes());
    fix_crc(&mut wrong_ver);
    assert_eq!(
        Battle::from_checkpoint(&wrong_ver).unwrap_err(),
        CheckpointError::UnsupportedVersion { found: other_ver, expected: CHECKPOINT_FORMAT_VERSION }
    );

    // 3. Incompatible build: rules version, engine version, game data fingerprint.
    // Header layout after prefix (11 bytes):
    //   [11..13] rules_version (u16 LE)
    //   [13..15] ver_len (u16 LE)
    //   [15..15+ver_len] engine_version UTF-8
    //   [15+ver_len..23+ver_len] data_fingerprint (u64 LE)
    let mut wrong_rules = cp.clone();
    let bad_rules = CHECKPOINT_RULES_VERSION + 1;
    wrong_rules[11..13].copy_from_slice(&bad_rules.to_le_bytes());
    fix_crc(&mut wrong_rules);
    assert!(matches!(Battle::from_checkpoint(&wrong_rules), Err(CheckpointError::IncompatibleBuild { .. })));

    let ver_len = u16::from_le_bytes([cp[13], cp[14]]) as usize;
    let mut wrong_engine = cp.clone();
    wrong_engine[15] ^= 0x01;
    fix_crc(&mut wrong_engine);
    assert!(matches!(Battle::from_checkpoint(&wrong_engine), Err(CheckpointError::IncompatibleBuild { .. })));

    let mut wrong_fp = cp.clone();
    wrong_fp[15 + ver_len] ^= 0xFF;
    fix_crc(&mut wrong_fp);
    assert!(matches!(Battle::from_checkpoint(&wrong_fp), Err(CheckpointError::IncompatibleBuild { .. })));

    // 4. Damaged data (checksum mismatch and trailing garbage).
    let mut flipped = cp.clone();
    let mid = cp.len() / 2;
    flipped[mid] ^= 0x80;
    assert_eq!(Battle::from_checkpoint(&flipped).unwrap_err(), CheckpointError::Corrupted);

    let mut trailing = cp.clone();
    trailing.push(0);
    assert_eq!(Battle::from_checkpoint(&trailing).unwrap_err(), CheckpointError::Corrupted);

    // 5. Cut-off data at every length 1..cp.len().
    for len in 1..cp.len() {
        assert_eq!(
            Battle::from_checkpoint(&cp[..len]).unwrap_err(),
            CheckpointError::Truncated,
            "truncation at len={len}/{}",
            cp.len()
        );
    }
}

#[test]
fn untrusted_bytes_and_checksum_fixed_mutations_never_panic() {
    let format = Format::gen9_doubles();
    let team = sample_team(&format);
    let mut battle = Battle::new(format, [team.clone(), team], BattleOptions::new(Seed::fast(21))).unwrap();
    let mut policy = BattleRng::new(Seed::fast(22));
    for _ in 0..3 {
        if battle.is_over() {
            break;
        }
        for side in SideId::BOTH {
            let l = *battle.legal_actions(side);
            if !l.is_waiting() {
                battle.submit(side, l.sample(&mut policy)).unwrap();
            }
        }
    }
    let cp = battle.checkpoint();

    // Flip every single byte once (without fixing CRC -> must be refused).
    for i in 0..cp.len() {
        let mut bad = cp.clone();
        bad[i] ^= 0x55;
        assert!(Battle::from_checkpoint(&bad).is_err(), "byte flip at {i} unexpectedly succeeded");
    }

    // Mutate bytes inside the payload AND fix the CRC so the decoder itself is
    // exercised. Every mutation must either return Err or yield a battle that
    // plays on without panicking.
    let ver_len = u16::from_le_bytes([cp[13], cp[14]]) as usize;
    let payload_start = 11 + 2 + 2 + ver_len + 8;
    let payload_end = cp.len() - 4;
    let mut rng = BattleRng::new(Seed::fast(0xDEAD_BEEF));
    let mut accepted = 0usize;
    let mut rejected = 0usize;

    // Deterministic stride across the entire payload.
    let step = ((payload_end - payload_start) / 250).max(1);
    for idx in (payload_start..payload_end).step_by(step) {
        for xor in [0x01u8, 0xFFu8] {
            let mut mutated = cp.clone();
            mutated[idx] ^= xor;
            fix_crc(&mut mutated);
            match Battle::from_checkpoint(&mutated) {
                Err(_) => rejected += 1,
                Ok(mut b) => {
                    accepted += 1;
                    // Play a few turns to ensure no panic on the restored battle.
                    for _ in 0..10 {
                        if b.is_over() {
                            break;
                        }
                        for side in SideId::BOTH {
                            let l = *b.legal_actions(side);
                            if !l.is_waiting() {
                                let _ = b.submit(side, l.sample(&mut rng));
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(rejected > 0, "expected some payload mutations to be rejected");
    let _ = accepted;

    // Feed purely random bytes and framed random payloads (with valid header & CRC).
    for trial in 0..200 {
        let len = (rng.random(512) as usize) + 1;
        let mut buf = vec![0u8; len];
        for b in &mut buf {
            *b = rng.random(256) as u8;
        }
        assert!(Battle::from_checkpoint(&buf).is_err(), "raw random trial {trial}");

        // Now wrap random bytes in a valid header + CRC to hammer the decoder.
        let version = env!("CARGO_PKG_VERSION").as_bytes();
        let body_len = 2 + 2 + version.len() + 8 + buf.len();
        let mut framed = Vec::with_capacity(11 + body_len + 4);
        framed.extend_from_slice(b"PKPC");
        framed.push(1);
        framed.extend_from_slice(&CHECKPOINT_FORMAT_VERSION.to_le_bytes());
        framed.extend_from_slice(&(body_len as u32).to_le_bytes());
        framed.extend_from_slice(&CHECKPOINT_RULES_VERSION.to_le_bytes());
        framed.extend_from_slice(&(version.len() as u16).to_le_bytes());
        framed.extend_from_slice(version);
        framed.extend_from_slice(&data_fingerprint().to_le_bytes());
        framed.extend_from_slice(&buf);
        let sum = crc32(&framed);
        framed.extend_from_slice(&sum.to_le_bytes());
        if let Ok(mut b) = Battle::from_checkpoint(&framed) {
            for _ in 0..5 {
                if b.is_over() {
                    break;
                }
                for side in SideId::BOTH {
                    let l = *b.legal_actions(side);
                    if !l.is_waiting() {
                        let _ = b.submit(side, l.sample(&mut rng));
                    }
                }
            }
        }
    }
}

/// Restores after every choice and plays on from the restored battle beside
/// the original, so a state the decoder refuses or changes shows at the step
/// that made it.
#[test]
fn restoring_after_every_choice_never_diverges() {
    let mut restores = 0usize;
    for format in Format::presets() {
        let team = sample_team(format);
        for seed in 0..25u64 {
            let options = BattleOptions::new(Seed::fast(seed));
            let mut orig = Battle::new(format.clone(), [team.clone(), team.clone()], options).unwrap();
            orig.record_outcomes(true);
            let mut chained = orig.clone();
            let mut policy = BattleRng::new(Seed::fast(1_000 + seed));
            while !orig.is_over() {
                for side in SideId::BOTH {
                    let legal = *orig.legal_actions(side);
                    if legal.is_waiting() || orig.is_over() {
                        continue;
                    }
                    let choice = legal.sample(&mut policy);
                    orig.submit(side, choice).unwrap();
                    chained.submit(side, choice).unwrap();
                    chained = Battle::from_checkpoint(&chained.checkpoint())
                        .unwrap_or_else(|e| panic!("{} seed {seed} turn {}: {e}", format.id, orig.turn()));
                    assert_same_snapshot(&orig, &chained, &format!("{} seed {seed}", format.id));
                    restores += 1;
                }
            }
        }
    }
    assert!(restores > 1_000);
}

/// A preview that brings fewer Pokémon than there are active slots once
/// restored into a battle that panicked in play.
#[test]
fn a_preview_bringing_fewer_than_the_active_slots_is_refused() {
    let format = Format { team_preview: TeamPreview::Pick(1), ..Format::gen9_vgc() };
    let team = sample_team(&format);
    let battle = Battle::new(format, [team.clone(), team], BattleOptions::new(Seed::fast(1))).unwrap();
    assert_eq!(
        Battle::from_checkpoint(&battle.checkpoint()).unwrap_err(),
        CheckpointError::InvalidData("TeamPreview::Pick brings too few")
    );
}

/// Revival Blessing leaves a fainted ally standing again in an empty active
/// slot, which restoring must accept at every step.
#[test]
fn restoring_through_revival_blessing_never_diverges() {
    let format = Format::gen9_doubles();
    let team = Team::new(vec![
        PokemonSet::new(s::PAWMOT).with_moves(&[m::REVIVAL_BLESSING, m::TACKLE]),
        PokemonSet::new(s::PAWMOT).with_moves(&[m::REVIVAL_BLESSING, m::TACKLE, m::U_TURN]),
        PokemonSet::new(s::DRAGAPULT).with_moves(&[m::EXPLOSION, m::U_TURN]),
        PokemonSet::new(s::DRAGAPULT).with_moves(&[m::EXPLOSION, m::DRACO_METEOR]),
    ]);
    for seed in 0..300u64 {
        let options = BattleOptions::new(Seed::fast(seed));
        let mut orig = Battle::new(format.clone(), [team.clone(), team.clone()], options).unwrap();
        let mut chained = orig.clone();
        let mut policy = BattleRng::new(Seed::fast(5_000 + seed));
        while !orig.is_over() {
            for side in SideId::BOTH {
                let legal = *orig.legal_actions(side);
                if legal.is_waiting() || orig.is_over() {
                    continue;
                }
                let choice = legal.sample(&mut policy);
                orig.submit(side, choice).unwrap();
                chained.submit(side, choice).unwrap();
                chained = Battle::from_checkpoint(&chained.checkpoint())
                    .unwrap_or_else(|e| panic!("seed {seed} turn {}: {e}", orig.turn()));
                assert_same_snapshot(&orig, &chained, &format!("revival seed {seed}"));
            }
        }
    }
}
