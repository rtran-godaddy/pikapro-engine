//! Named outcomes: chosen results for some of a battle's random draws.
//!
//! A caller names what it wants ("Rock Slide by p1a misses p2b") with
//! [`Battle::set_outcomes`]; every draw nobody named stays random. An outcome is
//! named by what it is about, never by its place in the stream of draws,
//! which shifts whenever an earlier outcome changes.
//!
//! A named draw is still made, in Showdown's order, and its result is then
//! replaced: naming the results a battle would have had anyway changes
//! nothing, and with no names the battle is untouched.
//!
//! [`Battle::outcome_report`] says what became of each name, including the
//! ones that never came up or could not happen.
//! [`Battle::record_outcomes`] lists the outcomes that did come up, as names
//! that play them again.

use pikapro_data::MoveId;

use crate::battle::Battle;
use crate::state::Position;
use crate::util::StackVec;

/// What kind of draw an outcome is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OutcomeKind {
    /// Whether a move hits a target (yes or no).
    Hit,
    /// Whether a hit is a critical hit (yes or no).
    Crit,
    /// The damage roll in percent, 85 to 100.
    Damage,
    /// Whether a chance comes off: a move's secondary effect, an ability's,
    /// an item's or a condition's (yes or no). `effect` says which.
    Effect,
    /// The order of Pokémon with the same speed.
    SpeedTie,
    /// How long a condition lasts, as Showdown counts it.
    Turns,
    /// The number of hits of a multi-hit move.
    Hits,
}

/// The result of a draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutcomeValue {
    /// Whether it happens.
    Happens(bool),
    /// A number (damage percent, turns, hits).
    Number(u8),
    /// Who goes first, second, ... among the tied.
    Order(StackVec<Position, 4>),
}

/// An outcome by what it is about. What is `None` matches anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutcomeName {
    /// The kind of draw.
    pub kind: OutcomeKind,
    /// Who uses the move, or holds the ability, item or condition.
    pub user: Option<Position>,
    /// Who it happens to.
    pub target: Option<Position>,
    /// The move.
    pub move_id: Option<MoveId>,
    /// Which effect: `flinch`, `par`, `static`, `quickclaw`, ...
    pub effect: Option<String>,
    /// Which hit of a multi-hit move, from 1.
    pub hit: Option<u8>,
    /// Only the nth time that what is above comes up in the turn, from 1.
    pub nth: Option<u16>,
    /// The turn ([`Battle::turn`]) it is for.
    pub turn: u16,
    /// The wanted result.
    pub value: OutcomeValue,
}

/// What became of a named outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutcomeStatus {
    /// Its turn is not over and it has not come up.
    Pending,
    /// It came up and has the wanted result.
    Set,
    /// It came up at least once where the wanted result can't happen; the
    /// random result stood there.
    Impossible,
    /// It came up, but an earlier name in the list decided it.
    Overruled,
    /// Its turn is over and it never came up.
    NeverCameUp,
}

/// One line of [`Battle::outcome_report`].
#[derive(Clone, Debug)]
pub struct OutcomeReport {
    /// The outcome as named.
    pub name: OutcomeName,
    /// What became of it.
    pub status: OutcomeStatus,
    /// How often it came up.
    pub came_up: u16,
    /// How often it got the wanted result.
    pub set: u16,
    /// Why it was impossible, or empty.
    pub why: &'static str,
}

/// What a draw is about, given where it is made.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Label {
    pub kind: OutcomeKind,
    pub user: Option<Position>,
    pub target: Option<Position>,
    pub move_id: Option<MoveId>,
    /// Empty for none.
    pub effect: &'static str,
    /// 0 for none.
    pub hit: u8,
}

impl Label {
    pub(crate) fn new(kind: OutcomeKind) -> Label {
        Label { kind, user: None, target: None, move_id: None, effect: "", hit: 0 }
    }
    pub(crate) fn user(self, user: Position) -> Label {
        Label { user: Some(user), ..self }
    }
    pub(crate) fn target(self, target: Position) -> Label {
        Label { target: Some(target), ..self }
    }
    pub(crate) fn maybe_user(self, user: Option<Position>) -> Label {
        Label { user, ..self }
    }
    pub(crate) fn of_move(self, move_id: MoveId) -> Label {
        Label { move_id: Some(move_id), ..self }
    }
    pub(crate) fn effect(self, effect: &'static str) -> Label {
        Label { effect, ..self }
    }
    pub(crate) fn hit(self, hit: u8) -> Label {
        Label { hit, ..self }
    }
}

/// A label for a chance ([`OutcomeKind::Effect`]) of `user`'s.
pub(crate) fn chance_of(effect: &'static str, user: Position) -> Label {
    Label::new(OutcomeKind::Effect).effect(effect).user(user)
}

#[derive(Clone, Debug)]
pub(crate) struct Named {
    pub(crate) name: OutcomeName,
    pub(crate) came_up: u16,
    pub(crate) set: u16,
    pub(crate) impossible: u16,
    pub(crate) overruled: u16,
    pub(crate) why: &'static str,
}

#[derive(Clone, Debug)]
pub(crate) struct Drawn {
    pub(crate) turn: u16,
    pub(crate) label: Label,
    pub(crate) value: OutcomeValue,
}

/// Captures raw move damage (before capping at the target's HP or substitute
/// HP) for `query::query_hit`. Stored inside [`Outcomes`] so normal battles
/// pay no memory and no hot-path cost.
#[derive(Clone, Copy, Debug)]
pub(crate) struct QueryDamageCapture {
    pub target: Position,
    pub hit: bool,
    pub raw_damage: u32,
}

/// A battle's named outcomes and its record of draws. A battle without
/// either has none of this (`Battle::outcomes` is `None`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Outcomes {
    pub(crate) names: Vec<Named>,
    pub(crate) record: Option<Vec<Drawn>>,
    pub(crate) damage_capture: Option<QueryDamageCapture>,
}

/// The name that decided a draw, to report that its result did nothing.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Decided(Option<usize>);

fn matches(name: &OutcomeName, turn: u16, label: &Label, value: &OutcomeValue) -> bool {
    fn fits<T: PartialEq>(wanted: &Option<T>, got: Option<T>) -> bool {
        wanted.as_ref().is_none_or(|w| got.as_ref() == Some(w))
    }
    name.kind == label.kind
        && name.turn == turn
        && fits(&name.user, label.user)
        && fits(&name.target, label.target)
        && fits(&name.move_id, label.move_id)
        && name.effect.as_deref().is_none_or(|e| e == label.effect)
        && name.hit.is_none_or(|h| h == label.hit)
        // A tie is about the Pokémon in it: two of them must be named.
        && match (&name.value, value) {
            (OutcomeValue::Order(wanted), OutcomeValue::Order(tied)) => {
                tied.iter().filter(|p| wanted.contains(p)).count() >= 2
            }
            _ => true,
        }
}

/// `drawn` with the Pokémon in `wanted` in that order, in the places they
/// have between them; the others stay where they are.
fn reorder(drawn: &StackVec<Position, 4>, wanted: &StackVec<Position, 4>) -> StackVec<Position, 4> {
    let mut next = wanted.iter().filter(|p| drawn.contains(p));
    drawn.iter().map(|p| if wanted.contains(p) { *next.next().expect("as many as named") } else { *p }).collect()
}

impl Outcomes {
    /// The result of a draw that came out as `drawn`. `forbids` says why a
    /// result can't happen there.
    fn settle(
        &mut self,
        turn: u16,
        label: Label,
        drawn: OutcomeValue,
        forbids: impl Fn(&OutcomeValue) -> Option<&'static str>,
    ) -> (OutcomeValue, Decided) {
        let mut value = drawn;
        let mut decided = None;
        for (i, n) in self.names.iter_mut().enumerate() {
            if !matches(&n.name, turn, &label, &drawn) {
                continue;
            }
            n.came_up += 1;
            if n.name.nth.is_some_and(|nth| nth != n.came_up) {
                continue;
            }
            if decided.is_some() {
                n.overruled += 1;
                continue;
            }
            decided = Some(i);
            if let Some(why) = forbids(&n.name.value) {
                n.impossible += 1;
                n.why = why;
                continue;
            }
            n.set += 1;
            value = match (&drawn, &n.name.value) {
                (OutcomeValue::Order(drawn), OutcomeValue::Order(wanted)) => {
                    OutcomeValue::Order(reorder(drawn, wanted))
                }
                (_, wanted) => *wanted,
            };
        }
        if let Some(record) = &mut self.record {
            record.push(Drawn { turn, label, value });
        }
        (value, Decided(decided))
    }
}

pub(crate) const CERTAIN: &str = "the opposite is certain here";
pub(crate) const RANGE: &str = "outside what can be drawn here";
pub(crate) const NO_EFFECT: &str = "it came off but had no effect on the target";

// Every draw site that has a name goes through one of these. Each makes the
// draw first, whatever is named, and only then looks for a name: a battle
// without names pays one test.
impl Battle {
    /// `rng.chance(num, den)`.
    #[inline(always)]
    pub(crate) fn chance_named(&mut self, num: u32, den: u32, label: impl FnOnce() -> Label) -> bool {
        let drawn = self.rng.chance(num, den);
        if self.outcomes.is_none() { drawn } else { self.settle_chance(label(), drawn, num > 0, num < den).0 }
    }

    /// Settles a yes or no: `can` and `can_fail` say which results the draw
    /// (or, when nothing is drawn, the rules) allow.
    #[cold]
    #[inline(never)]
    pub(crate) fn settle_chance(&mut self, label: Label, drawn: bool, can: bool, can_fail: bool) -> (bool, Decided) {
        let turn = self.state.turn;
        let Some(o) = &mut self.outcomes else { return (drawn, Decided(None)) };
        let forbids = |v: &OutcomeValue| match v {
            OutcomeValue::Happens(yes) if if *yes { can } else { can_fail } => None,
            _ => Some(CERTAIN),
        };
        match o.settle(turn, label, OutcomeValue::Happens(drawn), forbids) {
            (OutcomeValue::Happens(yes), decided) => (yes, decided),
            _ => unreachable!("a yes or no stays one"),
        }
    }

    /// Settles a number that the draw takes from `min` to `max`.
    #[inline(always)]
    pub(crate) fn number_named(&mut self, drawn: u8, min: u8, max: u8, label: impl FnOnce() -> Label) -> u8 {
        if self.outcomes.is_none() { drawn } else { self.settle_number(label(), drawn, min, max) }
    }

    #[cold]
    #[inline(never)]
    fn settle_number(&mut self, label: Label, drawn: u8, min: u8, max: u8) -> u8 {
        let turn = self.state.turn;
        let Some(o) = &mut self.outcomes else { return drawn };
        let forbids = |v: &OutcomeValue| match v {
            OutcomeValue::Number(n) if (min..=max).contains(n) => None,
            _ => Some(RANGE),
        };
        match o.settle(turn, label, OutcomeValue::Number(drawn), forbids) {
            (OutcomeValue::Number(n), _) => n,
            _ => unreachable!("a number stays one"),
        }
    }

    /// Reports that the result `decided` asked for came off without effect
    /// (a burn on a Fire type, a critical hit on Shell Armor).
    #[inline]
    pub(crate) fn outcome_had_no_effect(&mut self, decided: Decided) {
        if let (Some(o), Some(i)) = (&mut self.outcomes, decided.0) {
            let n = &mut o.names[i];
            if n.name.value == OutcomeValue::Happens(true) && n.set > 0 {
                n.set -= 1;
                n.impossible += 1;
                n.why = NO_EFFECT;
            }
        }
    }

    /// Puts tied neighbours of the sorted (and shuffled) `list` in the
    /// named order. `at` gives an element's Pokémon.
    #[inline(always)]
    pub(crate) fn ties_named<T: Copy>(
        &mut self,
        what: &'static str,
        list: &mut [T],
        tied: impl Fn(&T, &T) -> bool,
        at: impl Fn(&T) -> Option<Position>,
    ) {
        if self.outcomes.is_some() {
            self.settle_ties(what, list, tied, at);
        }
    }

    #[cold]
    #[inline(never)]
    fn settle_ties<T: Copy>(
        &mut self,
        what: &'static str,
        list: &mut [T],
        tied: impl Fn(&T, &T) -> bool,
        at: impl Fn(&T) -> Option<Position>,
    ) {
        let turn = self.state.turn;
        let Some(o) = &mut self.outcomes else { return };
        for group in list.chunk_by_mut(|a, b| tied(a, b)) {
            let mut drawn = StackVec::<Position, 4>::new();
            for p in group.iter().filter_map(&at) {
                if !drawn.contains(&p) {
                    drawn.push(p);
                }
            }
            if drawn.len() < 2 {
                continue;
            }
            let label = Label::new(OutcomeKind::SpeedTie).effect(what);
            let (OutcomeValue::Order(order), _) = o.settle(turn, label, OutcomeValue::Order(drawn), |_| None) else {
                unreachable!("an order stays one")
            };
            if order[..] == drawn[..] {
                continue;
            }
            // Whose turn it is in the old order says whose elements now go
            // there: sort the Pokémon's elements by the new order, in the
            // places Pokémon had.
            let mut mine: Vec<T> = group.iter().filter(|x| at(x).is_some()).copied().collect();
            mine.sort_by_key(|x| order.iter().position(|p| Some(*p) == at(x)));
            let mut mine = mine.into_iter();
            for x in group.iter_mut().filter(|x| at(x).is_some()) {
                *x = mine.next().expect("as many as before");
            }
        }
    }

    /// Names outcomes, replacing the names given before. For a draw that
    /// several names fit, the first in the list decides.
    pub fn set_outcomes(&mut self, names: Vec<OutcomeName>) {
        let record = self.outcomes.take().and_then(|o| o.record);
        let names: Vec<Named> = names
            .into_iter()
            .map(|name| Named { name, came_up: 0, set: 0, impossible: 0, overruled: 0, why: "" })
            .collect();
        if !names.is_empty() || record.is_some() {
            self.outcomes = Some(Box::new(Outcomes { names, record, damage_capture: None }));
        }
    }

    /// What became of each outcome given to [`Battle::set_outcomes`], in
    /// that order.
    pub fn outcome_report(&self) -> Vec<OutcomeReport> {
        let Some(o) = &self.outcomes else { return Vec::new() };
        o.names
            .iter()
            .map(|n| OutcomeReport {
                name: n.name.clone(),
                status: if n.impossible > 0 {
                    OutcomeStatus::Impossible
                } else if n.set > 0 {
                    OutcomeStatus::Set
                } else if n.overruled > 0 {
                    OutcomeStatus::Overruled
                } else if !self.is_over() && self.turn() <= n.name.turn {
                    OutcomeStatus::Pending
                } else {
                    OutcomeStatus::NeverCameUp
                },
                came_up: n.came_up,
                set: n.set,
                why: n.why,
            })
            .collect()
    }

    /// Starts (afresh) or stops recording the outcomes that come up.
    pub fn record_outcomes(&mut self, on: bool) {
        let names = self.outcomes.take().map(|o| o.names).unwrap_or_default();
        let record = on.then(Vec::new);
        if !names.is_empty() || on {
            self.outcomes = Some(Box::new(Outcomes { names, record, damage_capture: None }));
        }
    }

    /// The outcomes that came up since [`Battle::record_outcomes`], in
    /// order, as names: given to [`Battle::set_outcomes`] on a copy of the
    /// battle from before, with the same choices, they play them again.
    pub fn recorded_outcomes(&self) -> Vec<OutcomeName> {
        let Some(record) = self.outcomes.as_ref().and_then(|o| o.record.as_ref()) else { return Vec::new() };
        let mut names = Vec::with_capacity(record.len());
        for (i, d) in record.iter().enumerate() {
            let l = &d.label;
            let mut name = OutcomeName {
                kind: l.kind,
                user: l.user,
                target: l.target,
                move_id: l.move_id,
                effect: (!l.effect.is_empty()).then(|| l.effect.to_string()),
                hit: (l.hit > 0).then_some(l.hit),
                nth: None,
                turn: d.turn,
                value: d.value,
            };
            let nth = record[..=i].iter().filter(|e| matches(&name, e.turn, &e.label, &e.value)).count();
            name.nth = Some(nth as u16);
            names.push(name);
        }
        names
    }

    /// Enables raw-damage capture for `target` during a damage-roll query.
    pub(crate) fn set_query_damage_capture(&mut self, target: Position) {
        let cap = Some(QueryDamageCapture { target, hit: false, raw_damage: 0 });
        match &mut self.outcomes {
            Some(o) => o.damage_capture = cap,
            None => self.outcomes = Some(Box::new(Outcomes { names: Vec::new(), record: None, damage_capture: cap })),
        }
    }

    /// Returns `(hit, raw_damage)` from raw-damage capture, clearing it.
    pub(crate) fn take_query_damage_capture(&mut self) -> Option<(bool, u32)> {
        self.outcomes.as_mut()?.damage_capture.take().map(|c| (c.hit, c.raw_damage))
    }

    /// Records raw move damage for `pos` before it is capped at HP.
    #[inline(always)]
    pub(crate) fn record_query_damage(&mut self, pos: Position, amount: u32) {
        if self.outcomes.is_some() {
            self.record_query_damage_cold(pos, amount);
        }
    }

    #[cold]
    #[inline(never)]
    fn record_query_damage_cold(&mut self, pos: Position, amount: u32) {
        if let Some(o) = &mut self.outcomes
            && let Some(cap) = &mut o.damage_capture
            && cap.target == pos
        {
            cap.hit = true;
            cap.raw_damage = cap.raw_damage.saturating_add(amount);
        }
    }
}
