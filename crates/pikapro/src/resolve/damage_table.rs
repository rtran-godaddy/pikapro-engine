//! [`Battle::damage_table`]: what every Pokémon's moves would do to every
//! foe now, and every Pokémon's Speed, without playing anything.
//!
//! It runs the engine's own steps on one scratch copy: the part of `useMove`
//! that settles the active move (type, category, priority, abilities and
//! items), each hit step for one target, then the damage calculation with
//! the middle roll. No second set of rules: what this file adds is the order
//! of the steps, which `moves.rs` interleaves with effects that must not
//! happen here.
//!
//! # Assumptions
//!
//! - The user gets to move: sleep, flinching, paralysis, PP, a disabled or
//!   locked move are for the caller. So are protection, redirection and what
//!   anyone else does this turn.
//! - A benched Pokémon counts as if it had just switched in, with no entry
//!   effect of its own or against it (no Intimidate, hazards, weather). It
//!   stands in its side's first empty or fainted slot, else in the first
//!   slot, in place of the Pokémon there. At team preview everyone is
//!   benched: each entry is one on one.
//! - A Speed is what orders moves of one priority. Draws and effects within
//!   that order (Quick Claw, Stall) are not in it.
//! - Damage is that of a hit, before it is limited to the HP left, without a
//!   critical hit unless one is certain.
//!
//! # The middle roll
//!
//! Damage stands for the mean over the 16 rolls (85% to 100%), but is one
//! calculation with a roll of 92.5%, not that mean. The game rounds down
//! after each step, so the two differ by rounding: `tests/damage_table.rs`
//! of `pikapro-teams` holds them to 1 HP plus 3% of the damage. That is no
//! reason for a mark: [`DamageMark::Approximate`] is about facts and draws
//! the table does not follow, whose effect can be of any size.

use pikapro_data::gen9::{abilities as a, items as i, moves as ids};
use pikapro_data::{Event, MoveCategory, MoveData, MoveId, MoveTarget, Type};

use super::targeting::{self, Targets};
use super::{
    abilities, boosts, conditions, effects, events, field, itemmoves, items, moves, multiturn, order, power, protect,
    queue, status, switching, volatiles,
};
use crate::battle::Battle;
use crate::outcome::{OutcomeKind, OutcomeName, OutcomeValue};
use crate::query::{BoardExtra, PokemonExtra, speed_facts};
use crate::rng::{BattleRng, Seed};
use crate::state::{
    BattleState, FieldState, MAX_ACTIVE, MAX_MOVES, MAX_TEAM, PokemonState, Position, SideId, Volatiles,
};

/// How far to trust one entry of a [`DamageTable`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DamageMark {
    /// Calculated by the engine's rules with the middle roll, which is close
    /// to the mean of the 16 rolls but not equal to it. A damage of 0 means
    /// the move does nothing to the target.
    Calculated = 0,
    /// Calculated too, but it hangs on something the table does not follow
    /// (a number of hits, this turn's other actions) or was not told (a fact
    /// that rows don't show). It can be far off.
    Approximate = 1,
    /// A damaging move the table does not cover. The numbers are NaN.
    NotCalculated = 2,
    /// Nothing to calculate: a status move, no move, a Pokémon that fainted
    /// or is not there. The numbers are NaN.
    #[default]
    Nothing = 3,
    /// The position can't be: every entry and Speed of the table has this
    /// mark, and there are no numbers.
    BadPosition = 4,
}

/// One move of one Pokémon against one foe.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DamageEntry {
    /// The damage of a hit with the middle roll (92.5%), as a share of the
    /// target's maximum HP: neither limited to the HP left nor multiplied by
    /// `hit`.
    pub damage: f32,
    /// The chance to hit, 0 to 1.
    pub hit: f32,
    /// What the two numbers are worth.
    pub mark: DamageMark,
}

impl DamageEntry {
    const NOTHING: DamageEntry = DamageEntry { damage: f32::NAN, hit: f32::NAN, mark: DamageMark::Nothing };
    const NOT_CALCULATED: DamageEntry = DamageEntry { mark: DamageMark::NotCalculated, ..DamageEntry::NOTHING };
}

/// See [`Battle::damage_table`].
#[derive(Clone, Debug, PartialEq)]
pub struct DamageTable {
    /// By the user's side, its team position, the move slot and the foe's
    /// team position.
    pub entries: [[[[DamageEntry; MAX_TEAM]; MAX_MOVES]; MAX_TEAM]; 2],
    /// By side and team position: the Speed actions are ordered by (higher
    /// first), so Trick Room is in it. 0 where there is none, but only
    /// `speed_marks` says so for certain.
    pub speed: [[i32; MAX_TEAM]; 2],
    /// What each Speed is worth: calculated, approximate (a fact that rows
    /// don't show was assumed), nothing (fainted or no Pokémon) or a bad
    /// position.
    pub speed_marks: [[DamageMark; MAX_TEAM]; 2],
}

impl DamageTable {
    pub(crate) const NOTHING: DamageTable = DamageTable {
        entries: [[[[DamageEntry::NOTHING; MAX_TEAM]; MAX_MOVES]; MAX_TEAM]; 2],
        speed: [[0; MAX_TEAM]; 2],
        speed_marks: [[DamageMark::Nothing; MAX_TEAM]; 2],
    };
}

impl Battle {
    /// The middle-roll damage and hit chance of every move of every Pokémon
    /// against every foe, and every Pokémon's Speed, in the current state.
    /// Team positions are those of
    /// [`SideState::team`](crate::state::SideState): the active Pokémon
    /// first.
    ///
    /// The battle is only read. `resolve/damage_table.rs` lists what is
    /// assumed; [`DamageMark`] says which entries to trust.
    pub fn damage_table(&self) -> DamageTable {
        let mut table = DamageTable::NOTHING;
        fill(&self.state, self.scratch(), None, &mut table);
        table
    }
}

/// What the giver of a position's rows knew beyond them.
#[derive(Clone, Copy)]
pub(crate) struct Facts<'a> {
    pub(crate) extra: &'a BoardExtra,
    /// Within a turn, as when a fainted Pokémon is replaced: some have acted.
    pub(crate) mid_turn: bool,
}

/// The scratch battle, with the Pokémon in the slots as they were put there:
/// what to go back to after each entry.
struct Board<'a> {
    home: &'a BattleState,
    b: Battle,
    facts: Option<Facts<'a>>,
    placed: [[PokemonState; MAX_ACTIVE]; 2],
    /// The slot a benched Pokémon of each side stands in.
    entry: [usize; 2],
    active: usize,
    /// Whether anyone here has a move that adds a type.
    adds_types: bool,
}

/// Fills in `table` for the state `home`, on `b`, a scratch battle in that
/// state. `facts` is given when the state was rebuilt from rows.
pub(crate) fn fill(home: &BattleState, mut b: Battle, facts: Option<Facts<'_>>, table: &mut DamageTable) {
    let active = b.format.active_per_side();
    b.rng = fresh_draws();
    let slots = |side: SideId| core::array::from_fn(|slot| standing(home, side, slot).unwrap_or_default());
    let entry = |side: SideId| {
        let filled = &home.side(side).active;
        (0..active).find(|&slot| filled[slot].is_none()).unwrap_or(0)
    };
    let mut board = Board {
        home,
        b,
        facts,
        placed: SideId::BOTH.map(slots),
        entry: SideId::BOTH.map(entry),
        active,
        adds_types: home.sides.iter().any(|s| s.team.iter().any(|m| m.moves.iter().any(|m| adds_type(m.id)))),
    };
    for (side, slot) in SideId::BOTH.into_iter().flat_map(|side| (0..active).map(move |slot| (side, slot))) {
        if let Some(mon) = board.b.state.side_mut(side).team.get_mut(slot) {
            *mon = board.placed[side.index()][slot];
        }
    }
    for side in SideId::BOTH {
        let foes = side.foe();
        // The active Pokémon, then each benched one in turn.
        for n in board.lineups(side) {
            board.bring_in(side, n);
            for (slot, at) in board.newcomers(side, n) {
                let user = Position::new(side, slot as u8);
                let id = board.b.state.at(user).expect("a live Pokémon").id;
                table.speed[side.index()][at] = super::mon_action_speed(&mut board.b, queue::MonRef { side, id });
                let known = n > 0
                    || facts.is_none_or(|f| speed_facts(&board.b, &f.extra.pokemon[side.index()][at], user).is_ok());
                table.speed_marks[side.index()][at] =
                    if known { DamageMark::Calculated } else { DamageMark::Approximate };
                undo_draws(&mut board.b);
            }
            let mut settled = [const { [const { None::<Settled> }; MAX_MOVES] }; MAX_ACTIVE];
            for m in board.lineups(foes) {
                let foe = |slot: usize| if m == 0 { slot } else { m - 1 };
                board.bring_in(foes, m);
                let targets: Targets = board.newcomers(foes, m).map(|(t, _)| Position::new(foes, t as u8)).collect();
                if targets.is_empty() {
                    continue;
                }
                // The first foes settle each move; benched ones reuse that
                // unless they (or the one they replace) have a say in it.
                let again = m > 0 && board.has_a_say(foes, m);
                for (slot, at) in board.newcomers(side, n) {
                    let user = Position::new(side, slot as u8);
                    for (i, kept) in
                        settled[slot].iter_mut().enumerate().take(board.b.state.at(user).map_or(0, |u| u.moves.len()))
                    {
                        if again {
                            *kept = None;
                        }
                        let row = &mut table.entries[side.index()][at][i];
                        board.use_on((user, at), i, &targets, kept, |t| foe(t.slot as usize), |t, e| row[t] = e);
                    }
                }
                if again {
                    settled = [const { [const { None }; MAX_MOVES] }; MAX_ACTIVE];
                }
            }
            board.send_back(foes);
        }
        board.send_back(side);
    }
    debug_assert!(board.is_home(), "the damage table left a change in its scratch copy");
}

/// `mon` for a slot, with a stored Speed that says only which slot: event
/// handlers of two Pokémon then run in one order, whatever their Speeds. That
/// order can show in the rounding of a chain of modifiers, and keeping it
/// makes a pair's damage independent of everyone's Speed.
fn in_order(side: SideId, slot: usize, mut mon: PokemonState) -> PokemonState {
    // Not 0, which is what side and field conditions have.
    mon.speed = -((side.index() * MAX_ACTIVE + slot + 1) as i32);
    mon
}

/// The Pokémon at a slot's team position, to put in the slot. One that is not
/// in play, as at team preview, counts as fainted: it must not pass for an
/// ally or another target.
fn standing(home: &BattleState, side: SideId, slot: usize) -> Option<PokemonState> {
    let s = home.side(side);
    let mut mon = in_order(side, slot, *s.team.get(slot)?);
    if s.active[slot].is_none() {
        mon.hp = 0;
    }
    Some(mon)
}

/// Marks an Unnerve as announced, as it is from its holder's entry on: only
/// then do foes not eat their Berries.
pub(crate) fn announce(mon: &mut PokemonState) {
    if matches!(mon.ability, a::UNNERVE | a::AS_ONE_GLASTRIER | a::AS_ONE_SPECTRIER) {
        mon.volatile_counters.ability_state.unnerved = true;
    }
}

/// Moves that add a type, which no row shows.
fn adds_type(move_id: MoveId) -> bool {
    matches!(move_id, ids::TRICK_OR_TREAT | ids::FORESTS_CURSE)
}

impl Board<'_> {
    /// 0 for the side as it stands, then `at + 1` for each live Pokémon at a
    /// team position `at` that is not in play: the bench, or everyone at team
    /// preview.
    fn lineups(&self, side: SideId) -> impl Iterator<Item = usize> + use<> {
        let s = self.home.side(side);
        let live = s.team.iter().enumerate().filter(|(at, m)| !m.is_fainted() && !s.is_active(*at as u8));
        let bits = live.fold(0u8, |bits, (at, _)| bits | 1 << at);
        (0..=MAX_TEAM).filter(move |&n| n == 0 || bits & 1 << (n - 1) != 0)
    }

    /// The slot and team position of each live Pokémon that lineup `n` of
    /// `side` adds.
    fn newcomers(&self, side: SideId, n: usize) -> impl Iterator<Item = (usize, usize)> + use<> {
        let entry = self.entry[side.index()];
        let live: [bool; MAX_ACTIVE] = core::array::from_fn(|slot| {
            slot < self.active && self.b.state.at(Position::new(side, slot as u8)).is_some_and(|m| !m.is_fainted())
        });
        (0..self.active)
            .filter(move |&slot| live[slot] && (n == 0 || slot == entry))
            .map(move |slot| (slot, if n == 0 { slot } else { n - 1 }))
    }

    /// Puts back the Pokémon `side` has in play.
    fn send_back(&mut self, side: SideId) {
        let slot = self.entry[side.index()];
        let s = self.home.side(side);
        self.b.state.side_mut(side).active = s.active;
        if let Some(mon) = standing(self.home, side, slot) {
            self.b.state.side_mut(side).team[slot] = mon;
            self.placed[side.index()][slot] = mon;
        }
    }

    /// Puts lineup `n` of `side` in play.
    fn bring_in(&mut self, side: SideId, n: usize) {
        if n == 0 {
            return self.send_back(side);
        }
        let incoming = &self.home.side(side).team[n - 1];
        // What `switch_in` does to the incoming Pokémon's own state. The one
        // it replaces is not put on the bench: nothing here reads that.
        let slot = self.entry[side.index()];
        let b = &mut self.b;
        let s = b.state.side_mut(side);
        s.active[slot] = Some(slot as u8);
        let mon = &mut s.team[slot];
        *mon = *incoming;
        let attacked = mon.volatile_counters.times_attacked;
        mon.clear_volatile_state();
        mon.volatile_counters.times_attacked = attacked;
        mon.active_move_actions = 0;
        mon.record.used_moves = 0;
        if let Some(types) = abilities::switchin::multitype_types_of(&b.format, mon) {
            mon.base_types = types;
            mon.types = mon.tera_types().unwrap_or(types);
        }
        status::switch_in(mon);
        *mon = in_order(side, slot, *mon);
        let pos = Position::new(side, slot as u8);
        abilities::new_ability_state(b, pos);
        items::new_item_state(b, pos);
        announce(b.state.at_mut(pos).expect("just put there"));
        self.placed[side.index()][slot] = b.state.side(side).team[slot];
    }

    /// Whether lineup `n` of `side` can change how a foe's move settles, seen
    /// from the lineup as it stands: another number of targets, an ability or
    /// item that handles those events for others, or one that suppresses
    /// abilities or weather.
    fn has_a_say(&self, side: SideId, n: usize) -> bool {
        const SETTLING: [Event; 5] =
            [Event::ModifyPriority, Event::ModifyType, Event::ModifyMove, Event::TryMove, Event::PrepareHit];
        let s = self.home.side(side);
        let slot = self.entry[side.index()];
        if s.active[slot].is_none() {
            return true;
        }
        let dex = self.b.format.dex;
        [&s.team[slot], &s.team[n - 1]].into_iter().any(|mon| {
            let mut events = dex.ability(mon.ability).events_prefixed.0;
            events |= mon.item.map_or(0, |i| dex.item(i).events_prefixed.0);
            SETTLING.iter().any(|&e| events & (1 << e as u32) != 0)
                // Not a target, so a spread move may be left with one.
                || mon.volatiles.has(Volatiles::COMMANDING)
                || matches!(mon.ability, a::NEUTRALIZING_GAS | a::CLOUD_NINE | a::AIR_LOCK)
        })
    }

    fn is_home(&self) -> bool {
        let mut state = self.b.state;
        for (now, home) in state.sides.iter_mut().zip(&self.home.sides) {
            for (slot, (now, was)) in now.team.iter_mut().zip(home.team.iter()).enumerate().take(self.active) {
                now.speed = was.speed;
                // A slot that is not in play was filled as fainted.
                if home.active[slot].is_none() {
                    now.hp = was.hp;
                }
            }
        }
        state == *self.home
    }

    fn set_field(&mut self, field: FieldState) {
        if self.b.state.field != field {
            self.b.state.field = field;
            self.b.conditions_changed();
        }
    }

    /// Undoes what an entry changed. Much can: an eaten Berry (and the
    /// Symbiosis that follows it), a Gem, broken screens, stolen boosts and
    /// the abilities that note them.
    fn restore(&mut self) {
        self.set_field(self.home.field);
        for side in SideId::BOTH {
            let home = &self.home.side(side).conditions;
            if self.b.state.side(side).conditions != *home {
                self.b.state.side_mut(side).conditions = *home;
                self.b.conditions_changed();
            }
            for (slot, mon) in self.placed[side.index()].iter().enumerate().take(self.active) {
                if let Some(now) = self.b.state.side_mut(side).team.get_mut(slot) {
                    *now = *mon;
                }
            }
        }
    }

    /// Supreme Overlord counts the fainted allies on entry, which is left out
    /// for a benched Pokémon.
    fn uncounted(&self, user: Position, at: usize) -> bool {
        !self.home.side(user.side).is_active(at as u8)
            && self.placed[user.side.index()][user.slot as usize].ability == a::SUPREME_OVERLORD
            && self.home.side(user.side).total_fainted > 0
    }

    /// Whether the entry hangs on a fact that the caller did not give, so
    /// that [`assume`] had to guess it: those `query_hit` asks for.
    fn guesses(
        &self,
        Facts { extra: facts, mid_turn }: Facts<'_>,
        (user, at): (Position, usize),
        (target, foe): (Position, usize),
        move_id: MoveId,
    ) -> bool {
        let known = |pos: Position, at: usize| &facts.pokemon[pos.side.index()][at];
        let (u, t) = (
            &self.placed[user.side.index()][user.slot as usize],
            &self.placed[target.side.index()][target.slot as usize],
        );
        let (ux, tx) = (known(user, at), known(target, foe));
        let out = |at: usize| self.home.side(user.side).is_active(at as u8);
        let paradox = Volatiles::PROTOSYNTHESIS | Volatiles::QUARK_DRIVE;
        let no_added = |m: &PokemonState, x: &PokemonExtra, at: bool| {
            self.adds_types && at && !m.terastallized && x.added_type.is_none()
        };
        let volatile = |m: &PokemonState, flag: u128, known: bool| !known && m.volatiles.has(flag);
        // Facts that begin anew with a Pokémon's turn on the field. It may
        // have acted if it has been there for a turn, or this turn after
        // others moved, or has used a move; a Dancer's copy leaves no trace.
        // Else they are known: a benched Pokémon comes in anew.
        let acted = out(at)
            && (u.active_turns > 1
                || mid_turn && u.active_turns == 1
                || u.last_move.is_some()
                || u.ability == a::DANCER);
        volatile(u, paradox, ux.paradox_stat.is_some())
            || volatile(t, paradox, tx.paradox_stat.is_some())
            || volatile(u, Volatiles::TRANSFORMED, ux.transform_species.is_some())
            || volatile(t, Volatiles::TRANSFORMED, tx.transform_species.is_some())
            // The streak also ends if the move did not succeed last turn.
            || volatile(
                u,
                Volatiles::METRONOME,
                ux.metronome_count.is_some() && ux.metronome_move.is_some() && ux.move_last_turn.is_some(),
            )
            || volatile(u, Volatiles::HELPING_HAND, ux.helping_hand.is_some())
            || volatile(u, Volatiles::ROOST, ux.original_types.is_some())
            || volatile(t, Volatiles::ROOST, tx.original_types.is_some())
            || u.volatiles.has(Volatiles::LOCK_ON)
            // Its crit stages are two for a Pokémon that was a Dragon when
            // cheered, which no fact says.
            || u.volatiles.has(Volatiles::DRAGON_CHEER)
            || (t.volatiles.has(Volatiles::CHARGING) && tx.charge_move.is_none())
            || no_added(u, ux, out(at))
            || no_added(t, tx, self.home.side(target.side).is_active(foe as u8))
            || (u.terastallized
                && (ux.pre_tera_types.is_none()
                    || if u.tera_type == Type::Stellar {
                        ux.stellar_boosted.is_none()
                    } else {
                        ux.original_types.is_none()
                    }))
            || match u.ability {
                a::PROTEAN | a::LIBERO => acted && ux.protean_used.is_none(),
                a::SUPREME_OVERLORD => {
                    out(at) && self.home.side(user.side).total_fainted > 0 && ux.supreme_overlord.is_none()
                }
                a::SLOW_START => out(at) && ux.slow_start.is_none(),
                a::STANCE_CHANGE | a::GULP_MISSILE => ux.evs.is_none() || ux.ivs.is_none() || ux.nature.is_none(),
                _ => false,
            }
            || match move_id {
                ids::RAGE_FIST => ux.times_attacked.is_none(),
                ids::FAKE_OUT | ids::FIRST_IMPRESSION => acted && ux.active_move_actions.is_none(),
                ids::STOMPING_TANTRUM | ids::TEMPER_FLARE => out(at) && ux.move_last_turn.is_none(),
                ids::RETALIATE => facts.sides[user.side.index()].fainted_last_turn.is_none(),
                ids::ECHOED_VOICE => facts.field.echoed_voice.is_none(),
                ids::LAST_RESORT => out(at) && ux.used_moves.is_none(),
                ids::BELCH => ux.ate_berry.is_none(),
                ids::ELECTRO_BALL | ids::GYRO_BALL => {
                    speed_facts(&self.b, ux, user).is_err() || speed_facts(&self.b, tx, target).is_err()
                }
                _ => false,
            }
    }

    /// The entries of the user's move slot `i` against each of `targets`.
    /// `kept` is the move as an earlier lineup of foes settled it.
    fn use_on(
        &mut self,
        (user, at): (Position, usize),
        i: usize,
        targets: &Targets,
        kept: &mut Option<Settled>,
        foe: impl Fn(Position) -> usize,
        mut put: impl FnMut(usize, DamageEntry),
    ) {
        let dex = self.b.format.dex;
        let move_id = self.placed[user.side.index()][user.slot as usize].moves[i].id;
        if move_id.index() >= dex.moves.len() {
            return;
        }
        let base = dex.move_(move_id);
        if base.category == MoveCategory::Status {
            return;
        }
        if not_covered(move_id, base) {
            targets.iter().for_each(|&t| put(foe(t), DamageEntry::NOT_CALCULATED));
            return;
        }
        let own = reads_target(move_id);
        for &t in targets.iter() {
            if own || kept.is_none() {
                let active = settle(&mut self.b, user, move_id, base, t);
                let mon = self.b.state.sides[user.side.index()].team[user.slot as usize];
                let tossed = undo_draws(&mut self.b) && move_id == ids::SHELL_SIDE_ARM;
                let (field, state) = (self.b.state.field, self.b.move_state);
                *kept = Some(Settled { active, mon, field, state, priority: self.b.order.priority_override, tossed });
            } else {
                // Each target is a separate question. A previous TryHit
                // (e.g. Flash Fire) may have changed accuracy.
                let kept = kept.as_ref().expect("checked above");
                self.b.active_move = Some((user, move_id));
                order::set_active_move(&mut self.b, move_id, None, kept.priority);
                self.b.move_state = kept.state;
                self.set_field(kept.field);
                self.b.state.sides[user.side.index()].team[user.slot as usize] = kept.mon;
            }
            let settled = kept.as_ref().expect("settled above");
            let mut entry = settled
                .active
                .as_ref()
                .map_or(NO_EFFECT, |(data, spread)| hit(&mut self.b, user, move_id, data, *spread, t));
            let tossed = settled.tossed;
            undo_draws(&mut self.b);
            if entry.mark == DamageMark::Calculated
                && (tossed
                    || self.uncounted(user, at)
                    || self.facts.is_some_and(|facts| self.guesses(facts, (user, at), (t, foe(t)), move_id)))
            {
                entry.mark = DamageMark::Approximate;
            }
            put(foe(t), entry);
            self.restore();
        }
    }
}

/// A move as its user would use it now.
struct Settled {
    /// Its active data and whether it is a spread hit; `None` if it fails.
    active: Option<(MoveData, bool)>,
    /// The user, as settling the move left it (Protean, a Choice item).
    mon: PokemonState,
    /// The field, which Echoed Voice changes.
    field: FieldState,
    state: events::MoveState,
    priority: Option<i8>,
    /// Whether a coin tossed for Shell Side Arm's category. Other draws only
    /// order handlers of the same Speed.
    tossed: bool,
}

/// The scratch battle's random stream, as [`Battle::scratch`] and a board
/// start it.
fn fresh_draws() -> BattleRng {
    BattleRng::new(Seed::fast(0))
}

/// Whether the last step took a random draw. The stream starts afresh, so
/// that no entry hangs on the draws before it.
fn undo_draws(b: &mut Battle) -> bool {
    let fresh = fresh_draws();
    let drew = b.rng != fresh;
    if drew {
        b.rng = fresh;
    }
    drew
}

/// Damaging moves whose damage hangs on what the table has no answer to: the
/// damage taken this turn, a random power, another turn, a fainting user.
fn not_covered(move_id: MoveId, data: &MoveData) -> bool {
    data.ohko
        || matches!(
            move_id,
            ids::COUNTER
                | ids::MIRROR_COAT
                | ids::METAL_BURST
                | ids::COMEUPPANCE
                | ids::FINAL_GAMBIT
                | ids::FLING
                | ids::PRESENT
                | ids::FUTURE_SIGHT
                | ids::DOOM_DESIRE
                | ids::BEAT_UP
                | ids::SPIT_UP
                | ids::ROLLOUT
                | ids::ICE_BALL
                | ids::FURY_CUTTER
                | ids::MAGNITUDE
        )
}

/// Moves whose power, or whether they work, depends on this turn's other
/// actions, on a draw, or on a turn of charging.
fn depends_on_turn(move_id: MoveId) -> bool {
    multiturn::is_two_turn(move_id)
        || matches!(
            move_id,
            ids::SUCKER_PUNCH
                | ids::THUNDERCLAP
                | ids::UPPER_HAND
                | ids::FOCUS_PUNCH
                | ids::SHELL_TRAP
                | ids::PAYBACK
                | ids::BOLT_BEAK
                | ids::FISHIOUS_REND
                | ids::AVALANCHE
                | ids::REVENGE
                | ids::ASSURANCE
                | ids::LASH_OUT
                | ids::ROUND
                | ids::FIRE_PLEDGE
                | ids::GRASS_PLEDGE
                | ids::WATER_PLEDGE
                | ids::FUSION_BOLT
                | ids::FUSION_FLARE
                | ids::FICKLE_BEAM
        )
}

/// Moves whose own `onModifyMove` or `onTry` reads the target.
fn reads_target(move_id: MoveId) -> bool {
    matches!(
        move_id,
        ids::HURRICANE
            | ids::THUNDER
            | ids::BLEAKWIND_STORM
            | ids::SANDSEAR_STORM
            | ids::WILDBOLT_STORM
            | ids::SHELL_SIDE_ARM
            | ids::POLTERGEIST
    )
}

/// The move fails, or the target is immune.
const NO_EFFECT: DamageEntry = DamageEntry { damage: 0.0, hit: 0.0, mark: DamageMark::Calculated };

/// `runMove` and `useMoveInner` up to the hit steps: the active move's data
/// and whether it is a spread hit. `None` if the move fails.
fn settle(
    b: &mut Battle,
    user: Position,
    move_id: MoveId,
    base: &'static MoveData,
    target: Position,
) -> Option<(MoveData, bool)> {
    let mon = b.state.at_mut(user).expect("the user is in a slot");
    mon.active_move_actions = mon.active_move_actions.saturating_add(1);
    b.active_move = Some((user, move_id));
    let priority = volatiles::queued_move(b, move_id).0;
    let priority = queue::modified_priority(b, user, Some(target), move_id, priority);
    order::set_active_move(b, move_id, None, Some(priority));
    b.order.called_move = None;
    b.move_state = events::MoveState::default();
    b.move_state.ignore_ability = base.unmodelled.contains(&"ignoreAbility");
    b.move_state.active_target = Some(target);
    let mut data = *base;
    if let Some(ty) = moves::modify_type(b, user, move_id) {
        data.ty = ty;
    }
    power::modify_move(b, user, move_id, &mut data, Some(target));
    moves::modify_type_event(b, user, Some(target), move_id, &mut data);
    if !conditions::modify_move_event(b, user, Some(target), move_id, &mut data)
        || !field::modify_move(b, user, move_id, &data)
    {
        return None;
    }
    b.move_state.category = Some(data.category);
    b.move_state.ty = Some(data.ty);
    let spread = matches!(data.target, MoveTarget::AllAdjacent | MoveTarget::AllAdjacentFoes)
        && targeting::get_move_targets(b, user, &data, target).0.len() > 1;
    // `TryMove` (heavy rain, Dazzling, Damp), then the move's own `onTry`s.
    let tried = events::move_event(b, Event::TryMove, user, Some(target), move_id, &data, events::Relay::True);
    if !tried.is_truthy()
        || !power::try_move(b, user, move_id)
        || !power::on_try(b, user, move_id)
        || !volatiles::try_move(b, user, move_id)
        || !switching::on_try(b, user, move_id)
        || !field::try_move(b, move_id)
        || (matches!(move_id, ids::SNORE | ids::LAST_RESORT) && !order::on_try(b, user, target, move_id))
        || !itemmoves::on_try(b, user, target, move_id)
    {
        return None;
    }
    // `PrepareHit`: Protean, Parental Bond.
    b.move_state.spread_hit = spread;
    let relay = events::move_event(b, Event::PrepareHit, user, Some(target), move_id, &data, events::Relay::True);
    if !relay.is_truthy() {
        return None;
    }
    if b.move_state.parental_bond {
        data.multihit = Some((2, 2));
    }
    Some((data, spread))
}

/// `trySpreadMoveHit`'s steps for one target, then its damage.
#[expect(clippy::float_arithmetic, reason = "read-only table output ratios, never used by battle resolution")]
fn hit(
    b: &mut Battle,
    user: Position,
    move_id: MoveId,
    data: &MoveData,
    spread: bool,
    target: Position,
) -> DamageEntry {
    b.move_state.active_target = Some(target);
    b.move_state.hit_number = 1;
    // A Tatsugiri inside its Dondozo is never hit.
    if b.state.at(target).is_some_and(|m| m.volatiles.has(Volatiles::COMMANDING)) {
        return NO_EFFECT;
    }
    if !field::try_hit(b, target, user, move_id, data) {
        return NO_EFFECT;
    }
    let mut one: Targets = [target].into_iter().collect();
    moves::try_hit_event(b, &mut one, user, move_id, data);
    if one.is_empty()
        || (!moves::ignores_type_immunity(b, move_id, data) && !events::run_immunity(b, target, data.ty, false))
        || !protect::try_immunity(b, target, user, data)
        || !power::try_immunity(b, target, user, move_id)
    {
        return NO_EFFECT;
    }
    let chance = match effects::accuracy(b, user, target, move_id, data) {
        Ok(chance) => chance.map_or(1.0, |c| c.min(100) as f32 / 100.0),
        Err(_) => return NO_EFFECT,
    };
    // What happens between the accuracy check and the damage: boosts are
    // stolen, screens break, a Gem is used up, Aura Break takes hold.
    if move_id == ids::SPECTRAL_THIEF {
        boosts::steal_positive_boosts(b, user, target, move_id);
    }
    if matches!(move_id, ids::BRICK_BREAK | ids::PSYCHIC_FANGS | ids::RAGING_BULL) {
        field::move_try_hit(b, target, user, move_id);
    }
    multiturn::try_hit(b, target, move_id);
    if !events::move_event(b, Event::TryPrimaryHit, target, Some(user), move_id, data, events::Relay::True).is_truthy()
    {
        return NO_EFFECT;
    }
    let typeless = move_id == ids::STRUGGLE;
    let roll = |b: &mut Battle, n: u8| {
        let fixed = power::damage_callback(b, user, target, move_id)
            .or_else(|| effects::fixed_damage(b, user, target, move_id, data));
        fixed.or_else(|| moves::middle_damage(b, user, target, move_id, data, spread, typeless, n)).unwrap_or(0) as f32
    };
    if move_id == ids::FICKLE_BEAM {
        // Three times in ten its power doubles: the mean of both.
        let all_out = |value| OutcomeName {
            kind: OutcomeKind::Effect,
            user: Some(user),
            target: None,
            move_id: Some(move_id),
            effect: Some("ficklebeam".into()),
            hit: None,
            nth: None,
            turn: b.turn(),
            value: OutcomeValue::Happens(value),
        };
        let cases = [(false, 0.7), (true, 0.3)].map(|(value, share)| (all_out(value), share));
        let mut damage = 0.0;
        // The second calculation starts where the first did: a resist
        // Berry is still there.
        let before = b.state;
        for (name, share) in cases {
            b.state = before;
            b.set_outcomes(vec![name]);
            damage += share * roll(b, 1);
        }
        b.outcomes = None;
        let max_hp = f32::from(b.state.side(target.side).team[target.slot as usize].max_hp());
        return DamageEntry { damage: damage / max_hp, hit: chance, mark: DamageMark::Approximate };
    }
    let grows = matches!(move_id, ids::TRIPLE_AXEL | ids::TRIPLE_KICK) || b.move_state.parental_bond;
    let mut damage = roll(b, 1);
    match data.multihit {
        Some((_, n)) if grows => (2..=n).for_each(|n| damage += roll(b, n)),
        Some(_) => damage *= effects::mean_hit_count(b, user, data),
        None => {}
    }
    let foe = &b.state.side(target.side).team[target.slot as usize];
    let max_hp = f32::from(foe.max_hp());
    let approximate = data.multihit.is_some()
        || depends_on_turn(move_id)
        || foe.volatiles.has(Volatiles::SUBSTITUTE)
        || multiturn::is_semi_invulnerable(b, target)
        || abilities::has_ability(b, user, a::ANALYTIC)
        || items::has_item(b, user, i::ZOOM_LENS)
        || abilities::has_ability(b, target, a::DISGUISE)
        || abilities::has_ability(b, target, a::ICE_FACE);
    let mark = if approximate { DamageMark::Approximate } else { DamageMark::Calculated };
    DamageEntry { damage: damage / max_hp, hit: chance, mark }
}
