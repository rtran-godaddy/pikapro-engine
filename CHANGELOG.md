# Changelog

Changes to the Rust crates. Before 1.0, a minor version may break the
API, and breaking changes are listed under "Changed (breaking)". The Python
package has its own [changelog](crates/pikapro-py/CHANGELOG.md).

## Unreleased

### Added

- `Battle::damage_table` (`DamageTable`, `DamageEntry`, `DamageMark`):
  the damage and hit chance of every Pokémon's moves against every foe,
  and every Pokémon's action Speed, without playing anything.
- `damage_table_from_arrays`: the same table for a position given as
  `arrays()` rows. What the rows don't show is assumed and marked.
- `pikapro::checkpoint` (`Battle::checkpoint`, `Battle::from_checkpoint`,
  `CheckpointError`, `CHECKPOINT_FORMAT_VERSION`,
  `CHECKPOINT_RULES_VERSION`, `data_fingerprint`): save a complete battle
  to versioned, checksummed bytes and restore it in another process
  without replaying from the start.
- `pikapro::query`: read-only damage-roll (`query_hit`) and opening-turn
  action-order (`query_order`) queries on a scratch `Board` rebuilt from
  `arrays()` rows or a `BattleState` plus optional `BoardExtra` facts.

### Changed (breaking)

- `ValidationFormat::champions_vgc_2026_reg_mc` and `champions_bss_reg_mc`
  ban 24 Pokémon besides the twelve items, as Showdown now does:
  Cobalion, Cryogonal, Dondozo, Flamigo, Flygon, Grafaiai,
  Greninja-Bond, Grumpig, Heatran, Kecleon, Latias, Latios, Porygon-Z,
  Regice, Regidrago, Regieleki, Regigigas, Regirock, Registeel,
  Seviper, Tatsugiri, Terrakion, Virizion and Zangoose (Heatran, Latias,
  Latios and Tatsugiri with every forme). A team with one fails there.
  `Regulation::MC.info().bans` lists them before the items.

### Changed

- Checked against Pokémon Showdown's master at commit `7aa073f`
  (2026-12-05), up from `fa76963`. Battles follow Showdown's changes
  since then:
  - Champions: Flash Fire's boost lasts until its holder leaves the
    field, even once it loses the ability (Mega Evolution, Skill Swap).
    `-start` is back, with no `-end`, and Baton Pass no longer passes it.
  - Champions: a Tatsugiri commanding from inside its Dondozo is no
    move's target. Spread moves, Dragon Darts' second hit, a random ally
    target and Pressure pass over it, and a move left with only it as
    its target has none. Order Up no longer boosts once that Tatsugiri
    has fainted.
- Data follows Showdown. The Champions sets change for Reg M-D and the
  Gen 9 sets are updated, so pikapro-teams' `Mode::Sets` teams for a
  seed differ from 0.3.0's outside the random battles. The random-battle
  generator now draws Tatsugiri's forme (`getForme`), which changes the
  `gen9randombattle` teams of seeds that draw a Tatsugiri.
- Champions validation: Greninja-Bond and Tatsugiri-Stretchy use their
  base species' learnsets, and Greninja-Bond is no longer event-only, so
  a team with either may validate differently.

## 0.3.0+outcomes.1 (2026-12-24)

### Added

- Named outcomes (prototype): `Battle::set_outcomes`, `outcome_report`, `record_outcomes` and
  `recorded_outcomes`
  choose the result of hits, critical hits, damage rolls, chances, speed
  ties, durations and numbers of hits. Everything else stays random.

## 0.3.0 (2026-12-02)

### Changed (breaking)

- `championsvgc` and `championsbss` are the current Champions
  regulation, Reg M-D (Showdown's `[Gen 9 Champions] VGC 2026 Reg M-D` and
  `BSS Reg M-D`), up from Reg M-C: the battle header, validation and the
  conformance oracle's format follow.
- `Format` has a new public field, `regulation: Option<Regulation>`: the
  Champions regulation whose teams the format allows (`None` elsewhere).
  A struct literal of `Format` needs it (or `..Format::champions_vgc()`
  and the like). Every regulation's formats keep the family id,
  `championsvgc` or `championsbss`.
- Reg M-B (`gen9championsvgc2026regmb` and its best-of-3) is refused
  everywhere: pikapro-server's stream, the channel reader,
  `ChannelSession` and the CLI's `--format` say it runs on Showdown's
  frozen `championsregmb` mod, which pikapro doesn't model. 0.2.0 played
  it as `championsvgc` with Wish and Strength Sap at 10 PP
  (`pikapro_server::format::reg_mb_dex`, now removed). BSS Reg M-B,
  which Showdown removed, isn't read either.
- pikapro-validate's `rules::Target` and `ProblemKind` have a new
  variant each, `Target::Unported` and `ProblemKind::UnportedBan`: a
  regulation's ban of a kind the validator doesn't check (`Ban` is
  non-exhaustive: a newer pikapro-data's) fails every team with a message
  saying so, rather than panicking. An exhaustive `match` on either needs
  the new arm.
- `ValidationFormat::champions_vgc_2026_reg_mc` and `champions_bss_reg_mc`
  ban Reg M-C's twelve items, as Showdown now does: a team holding one
  of them fails there.
- `ValidationFormat::all` gives Reg M-D's Champions formats where it gave
  Reg M-C's, and `ValidationFormat::for_preset` / `preset_id` map
  `championsvgc` and `championsbss` to `gen9championsvgc2026regmd` and
  `gen9championsbssregmd`.

### Added

- Champions validation is per regulation. `pikapro_data::Regulation`
  (re-exported by `pikapro`) has one value per regulation Showdown plays
  on its `champions` mod, M-C and M-D for now, with its Showdown formats
  (`RegulationFormatKind`: VGC, VGC best-of-3, BSS), their rulesets and
  its banlist (`RegulationInfo`, `Ban`), generated from Showdown's
  `config/formats.ts`. `Regulation::CURRENT` is M-D.
- `Format::for_regulation` (a regulation's VGC or BSS format:
  `championsvgc` or `championsbss` in it; `None` for its best-of-3, a
  series), its shorthands `Format::champions_vgc_reg` and
  `Format::champions_bss_reg`, and `Format::regulation_format` (the
  regulation and Showdown format a format plays). `Format::by_id` also
  reads every regulation's Showdown VGC and BSS ids.
- `ValidationFormat::for_regulation` and `ValidationFormat::for_format`
  (a format's validation format, by its regulation), and
  `ValidationFormat::by_id` and `for_preset` for every regulation's ids.
  A best-of-3 id validates as its regulation's VGC format. The battle
  header, pikapro-server's stream, the channel reader and
  pikapro-showdown-server map each regulation's Showdown ids to it; the
  server offers Reg M-D and Reg M-C, each validated as itself.
- `pikapro_protocol::channel::unsupported_reason` and
  `unsupported_format`: why a Showdown format id is refused, and the
  error message saying so (Reg M-B, with a server's suffixes such as
  `…regmbots`).
- `Format::lookup_id`: an id `Format::by_id` reads back as the same
  format and regulation (`championsvgc` in the current regulation,
  `gen9championsvgc2026regmc` in Reg M-C). Use it for file names and
  saved configurations; `Format::id` doesn't carry the regulation.
- `pikapro_data::gen9::abilities::SPECIAL_ORDER` (Tatsugiri's Megas: +1
  Special Attack on switch-in).

### Changed

- Dex IDs are append-only across Showdown versions: the ID ledgers in
  `crates/pikapro-data/src/ids/` fix every ID given out, a new species,
  move, ability or item gets the next ID of its table, and an entry
  Showdown removes keeps its ID. Special Order is `AbilityId(318)`; no
  other ID changed.
- Checked against Pokémon Showdown's master at commit `fa76963`
  (2026-12-02), up from `5b88c47`. Battles follow Showdown's changes
  since then:
  - Ghost types' immunity to trapping is checked by the moves that trap
    (`runTrappingImmunity`): Block, Mean Look and Spider Web say
    `-immune` against a Ghost type instead of failing, Jaw Lock traps
    neither Pokémon if either is a Ghost type or already trapped, and
    No Retreat gives a Ghost type the `trapped` volatile, which doesn't
    keep it from switching. Trapping no longer runs the `Immunity`
    event.
  - Champions (the December 2026 balance changes): Flash Fire's boost
    also works for a Mega and survives Mega Evolution, with no `-start`
    or `-end` line, and Baton Pass passes it; Stalwart's moves go through
    a substitute; Toxic Boost doubles physical moves; Frost Breath, Metal
    Sound, Screech and Steel Wing have 100% accuracy and Rock Slide 95%
    with a 20% flinch chance.
  - Champions: a move aimed at a Tatsugiri commanding from inside its
    Dondozo is redirected, as if the Tatsugiri had fainted.
  - Champions: Greninja-Bond Mega Evolves with Greninjite. Heatran-Mega's
    ability is Water Compaction.
- Data follows Showdown: Champions v1.3.0 makes 32 species legal
  (Heatran, Latias, Latios, Tatsugiri's formes and their Megas, the
  Regis, Cobalion, Terrakion, Virizion, Dondozo, Greninja-Bond and
  others), ten moves (Conversion, Conversion 2, Crush Grip, Doodle,
  Dragon Energy, Luster Purge, Magma Storm, Mist Ball, Order Up, Thunder
  Cage) and twelve items (Adrenaline Orb, Assault Vest, Choice Band,
  Choice Specs, Flame Orb, Heatranite, Latiasite, Latiosite, Mirror
  Herb, Tatsugirinite, Toxic Orb, Weakness Policy); 57 Champions
  learnsets change. Roaring Moon is in the Uber tier again (`gen9ou`
  validation). The random-battle generator and its sets follow
  Showdown's (Qwilfish's Flip Turn, Psychic coverage, Sheer Force
  counting moves with several secondaries).
- pikapro-teams' teams for a seed (`Mode::Sets` and `Mode::Uniform`)
  differ from 0.2.0's.

### Fixed

- pikapro-view: Slow Start's count (`ObservedCounters::slow_start_turns`)
  no longer counts the residuals of the turn its holder came in, as
  Showdown's doesn't (`activeTurns` is 0): it was one too high for a
  Pokémon that switched in during a turn.
- pikapro-view: a berry Cud Chew eats again (one a Fling fed it, say) is
  no longer taken for the held item when its effect shows (Leppa Berry's
  `-activate|...|[consumed]`): the item stays what it was.

## 0.2.0 (2026-11-19)

### Changed

- Checked against Pokémon Showdown's master at commit `5b88c47`
  (2026-11-18), up from `a5df827`. Battles follow Showdown's changes
  since then:
  - A Pokémon about to switch out after U-turn, Volt Switch, Eject Button
    or Emergency Exit gets Showdown's pre-switch update when the switch
    request is made, which can draw on a speed tie (issue #2).
  - A fainted Pokémon keeps its status when its side has nothing left to
    switch in (issue #2).
  - U-turn and the like don't flag their user to switch when nothing can
    come in.
  - In doubles, a switch during the turn (U-turn, Eject Button, Eject
    Pack, Emergency Exit, Roar) can't bring in the Pokémon the partner's
    switch already chose; Eject Pack and Eject Button don't activate when
    that was the only one left. Legal actions and choice checking follow.
  - No Retreat traps with a `trapped` volatile (`-activate|...|trapped`).
    A Pokémon already trapped, or a Ghost type, gets the boosts but not
    No Retreat's volatile, so it can use it again; in Champions an
    already trapped Pokémon gets the volatile silently and can't.
  - Struggle recoils off a hit that dealt no damage (Disguise, Ice Face).
  - Emergency Exit and Wimp Out don't activate when recoil or crash
    damage knocks their holder out.
  - Future Sight and Doom Desire no longer remove Protect and Endure, so
    Endure holds.
  - Baneful Bunker and Burning Bulwark poison or burn with their move as
    the cause: Poison Puppeteer confuses, and Safeguard and Flower Veil
    say they block it.
  - Destiny Bond does nothing if the attacker has fainted too.
  - Slow Start and Supreme Overlord write no end line when they are not
    in effect; a Pokémon that faints disguised by Illusion reverts its
    forme without a `detailschange` line.
  - Using Wish or a future attack on a slot whose earlier one will never
    resolve gives a hint saying so; the hint about future attacks
    starts at turn 255 (was 253).
  - Champions: Sheer Force no longer stops Eject Button, Red Card,
    Pickpocket, Berserk, Anger Shell, Color Change or Emergency Exit.
  - Champions: Last Resort is disabled until the Pokémon has used its
    other moves.
  - Champions: a Mega Sol Pokémon's Electro Shot charges in rain.
  - Champions: Encore changes the target's queued move without keeping
    its old priority or Quash order.
  - Champions: a non-Ghost's Curse aims at its user through its move
    target, and a Ghost's Curse can be redirected by Follow Me.
  - Rule lines, the Sleep Clause Mod hint and validation messages say
    "Pokemon" (`|rule|Species Clause: Limit one of each Pokemon`).
  - `gen9ou` validation reports OHKO Clause and Sleep Moves Clause moves
    as banned moves (`Breloom's move Spore is banned by Sleep Moves
    Clause.`).
  - The battle stream's input log writes a locked move or Struggle as the
    player sent it.
- Data follows Showdown: learnsets, Champions' Aura Guard (now
  standard), Darkranite and Heatranite (now Future in Champions), and
  the random-battle sets (Showdown's October balance patch). The ID
  tables are unchanged. The random-battle generator gives Weather Ball
  and Terrain Pulse their weather's and terrain's type and draws
  Squawkabilly's plumage in doubles. `pikapro-teams`' set pools for
  Champions and Gen 9 doubles are drawn again, so `Mode::Sets` teams
  differ from 0.1.0's.
- The team validator chainbreeds through up to three fathers, and a
  Shedinja's move from Ninjask needs the level Ninjask learns it at, as
  Showdown does.
- Battles simulate a few percent faster (2–6% measured, by format and
  teams) and `Battle::new` does about a tenth less work. The speed-ups
  change no results; only the Showdown changes above do.
- `pikapro-rl`'s `basic` observation is about a quarter cheaper to encode
  (same output for the same battle), and a `VecEnv` step about 7% faster.

### Changed (breaking)

- `Hint` has two new variants, `FutureMoveStuck` and `WishStuck`. `Hint`
  isn't `#[non_exhaustive]`, so an exhaustive `match` on it needs arms
  for them.
- `MoveRecord` has a new public field, `base_used_moves`: a transformed
  Pokémon's own move slots' used marks, which it gets back when the
  Transform ends. A struct literal of `MoveRecord` needs it (or
  `..Default::default()`).

### Added

- `Battle::queued_switch_ins`: the Pokémon that switches already queued
  this turn will bring in.

### Fixed

- A Pokémon able to both Terastallize and Mega Evolve in doubles (Power
  Construct Zygarde holding Zygardite, once Zygarde-Complete) no longer
  overflows its legal-action list (`StackVec capacity 32 exceeded` in
  `Battle::submit`). `MAX_SLOT_ACTIONS` is now 40, the most any slot can
  list.

## 0.1.0 (2026-11-10)

The first release, checked against Pokémon Showdown's master at commit
`a5df827`. The formats are `championsvgc`, `championsbss`, `gen9vgc`,
`gen9ou` (Smogon's `[Gen 9] OU`), Showdown's Gen 9 random battles
`gen9randombattle` and `gen9randomdoublesbattle`, and the custom games
`gen9singles` and `gen9doubles`. The crates are `pikapro`, `pikapro-data`,
`pikapro-protocol`, `pikapro-validate`, `pikapro-teams`, `pikapro-view`,
`pikapro-rl`, `pikapro-server` and `pikapro-cli`.
The minimum supported Rust version is 1.88.
