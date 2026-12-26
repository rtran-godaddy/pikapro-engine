//! Versioned checkpoints for [`Game`] (the Python `pikapro.Battle` wrapper).
//!
//! Embeds the core [`pikapro::Battle`] checkpoint inside the shared
//! [`pikapro::checkpoint`] envelope (`KIND_PYTHON_GAME`), appending the
//! wrapper-only state: both sides' [`TeamSheet`]s (for `teams()`, nicknames,
//! shininess, Poké Balls and `open_team_sheets()`), player names, per-side
//! [`RequestChanges`] (refused/unavailable choices) and per-side [`OwnTeam`]
//! (remembered PP for `view()`).

use std::sync::Arc;

use pikapro::checkpoint::{CheckpointError, KIND_PYTHON_GAME, load_envelope, save_envelope};
use pikapro::legal::Revealed;
use pikapro::util::StackVec;
use pikapro::{Gender, Investment, MAX_ACTIVE, MAX_MOVES, MAX_TEAM, PokemonSet, Team};
use pikapro_data::{AbilityId, Dex, ItemId, MoveId, Nature, SpeciesId, Stats, Type};
use pikapro_protocol::{SetExtras, TeamSheet};
use pikapro_view::{OwnTeam, TeamMon};

use crate::game::{Game, RequestChanges};
use crate::space::ActionSpace;

// ---------------------------------------------------------------------------
// Minimal local encoder/decoder for the Game wrapper suffix.

struct Enc(Vec<u8>);

impl Enc {
    fn new() -> Self {
        Self(Vec::with_capacity(1024))
    }
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn bool(&mut self, v: bool) {
        self.0.push(u8::from(v));
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn bytes(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
    fn str(&mut self, s: &str) {
        self.u32(u32::try_from(s.len()).expect("a name under 4 GiB"));
        self.bytes(s.as_bytes());
    }
    fn opt<T>(&mut self, opt: Option<T>, f: impl FnOnce(&mut Self, T)) {
        match opt {
            None => self.u8(0),
            Some(v) => {
                self.u8(1);
                f(self, v);
            }
        }
    }
}

struct Dec<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Dec<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    fn exact(&mut self, n: usize) -> Result<&'a [u8], CheckpointError> {
        let end = self.pos.checked_add(n).ok_or(CheckpointError::Truncated)?;
        if end > self.buf.len() {
            return Err(CheckpointError::Truncated);
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, CheckpointError> {
        Ok(self.exact(1)?[0])
    }
    fn bool(&mut self) -> Result<bool, CheckpointError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(CheckpointError::InvalidData("invalid bool in wrapper")),
        }
    }
    fn u16(&mut self) -> Result<u16, CheckpointError> {
        let b = self.exact(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, CheckpointError> {
        let b = self.exact(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    /// A string of any length the input holds, which is all that bounds what
    /// is copied out of it.
    fn str(&mut self) -> Result<String, CheckpointError> {
        let len = self.u32()? as usize;
        let b = self.exact(len)?;
        core::str::from_utf8(b)
            .map(str::to_string)
            .map_err(|_| CheckpointError::InvalidData("invalid UTF-8 string in wrapper"))
    }
    fn opt<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, CheckpointError>,
    ) -> Result<Option<T>, CheckpointError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(f(self)?)),
            _ => Err(CheckpointError::InvalidData("invalid option tag in wrapper")),
        }
    }
    fn finish(&self) -> Result<(), CheckpointError> {
        if self.pos == self.buf.len() {
            Ok(())
        } else {
            Err(CheckpointError::InvalidData("unexpected trailing bytes in wrapper"))
        }
    }
}

fn enc_type(e: &mut Enc, t: Type) {
    e.u8(match t {
        Type::Normal => 0,
        Type::Fire => 1,
        Type::Water => 2,
        Type::Electric => 3,
        Type::Grass => 4,
        Type::Ice => 5,
        Type::Fighting => 6,
        Type::Poison => 7,
        Type::Ground => 8,
        Type::Flying => 9,
        Type::Psychic => 10,
        Type::Bug => 11,
        Type::Rock => 12,
        Type::Ghost => 13,
        Type::Dragon => 14,
        Type::Dark => 15,
        Type::Steel => 16,
        Type::Fairy => 17,
        Type::Stellar => 18,
        Type::Unknown => 19,
    });
}

fn dec_type(d: &mut Dec<'_>) -> Result<Type, CheckpointError> {
    match d.u8()? {
        0 => Ok(Type::Normal),
        1 => Ok(Type::Fire),
        2 => Ok(Type::Water),
        3 => Ok(Type::Electric),
        4 => Ok(Type::Grass),
        5 => Ok(Type::Ice),
        6 => Ok(Type::Fighting),
        7 => Ok(Type::Poison),
        8 => Ok(Type::Ground),
        9 => Ok(Type::Flying),
        10 => Ok(Type::Psychic),
        11 => Ok(Type::Bug),
        12 => Ok(Type::Rock),
        13 => Ok(Type::Ghost),
        14 => Ok(Type::Dragon),
        15 => Ok(Type::Dark),
        16 => Ok(Type::Steel),
        17 => Ok(Type::Fairy),
        18 => Ok(Type::Stellar),
        19 => Ok(Type::Unknown),
        _ => Err(CheckpointError::InvalidData("invalid Type in wrapper")),
    }
}

fn enc_gender(e: &mut Enc, g: Gender) {
    e.u8(match g {
        Gender::Male => 0,
        Gender::Female => 1,
        Gender::Genderless => 2,
    });
}

fn dec_gender(d: &mut Dec<'_>) -> Result<Gender, CheckpointError> {
    match d.u8()? {
        0 => Ok(Gender::Male),
        1 => Ok(Gender::Female),
        2 => Ok(Gender::Genderless),
        _ => Err(CheckpointError::InvalidData("invalid Gender in wrapper")),
    }
}

fn dec_species(d: &mut Dec<'_>, dex: &Dex) -> Result<SpeciesId, CheckpointError> {
    let raw = d.u16()?;
    if (raw as usize) >= dex.species.len() {
        return Err(CheckpointError::InvalidData("SpeciesId out of bounds in wrapper"));
    }
    Ok(SpeciesId(raw))
}

fn dec_move(d: &mut Dec<'_>, dex: &Dex) -> Result<MoveId, CheckpointError> {
    let raw = d.u16()?;
    if (raw as usize) >= dex.moves.len() {
        return Err(CheckpointError::InvalidData("MoveId out of bounds in wrapper"));
    }
    Ok(MoveId(raw))
}

fn dec_ability(d: &mut Dec<'_>, dex: &Dex) -> Result<AbilityId, CheckpointError> {
    let raw = d.u16()?;
    if (raw as usize) >= dex.abilities.len() {
        return Err(CheckpointError::InvalidData("AbilityId out of bounds in wrapper"));
    }
    Ok(AbilityId(raw))
}

fn dec_item(d: &mut Dec<'_>, dex: &Dex) -> Result<ItemId, CheckpointError> {
    let raw = d.u16()?;
    if (raw as usize) >= dex.items.len() {
        return Err(CheckpointError::InvalidData("ItemId out of bounds in wrapper"));
    }
    Ok(ItemId(raw))
}

fn enc_sheet(e: &mut Enc, sheet: &TeamSheet) {
    let TeamSheet { team, extras } = sheet;
    let Team { sets } = team;
    e.u8(sets.len() as u8);
    for set in sets {
        let PokemonSet { species, level, ability, item, nature, investment, moves, tera_type, gender } = set;
        e.u16(species.0);
        e.u8(*level);
        e.u16(ability.0);
        e.opt(*item, |e, id| e.u16(id.0));
        e.u8(*nature as u8);
        match *investment {
            Investment::Evs { evs, ivs } => {
                e.u8(0);
                e.bytes(&evs.0);
                e.bytes(&ivs.0);
            }
            Investment::StatPoints(sp) => {
                e.u8(1);
                e.bytes(&sp.0);
            }
        }
        e.u8(moves.len() as u8);
        for &m in moves.iter() {
            e.u16(m.0);
        }
        e.opt(*tera_type, enc_type);
        e.opt(*gender, enc_gender);
    }
    e.u8(extras.len() as u8);
    for ex in extras {
        let SetExtras { name, shiny, happiness, pokeball, hp_type, gigantamax, dynamax_level } = ex;
        e.str(name);
        e.bool(*shiny);
        e.opt(*happiness, Enc::u8);
        e.str(pokeball);
        e.opt(*hp_type, enc_type);
        e.bool(*gigantamax);
        e.opt(*dynamax_level, Enc::u8);
    }
}

fn dec_sheet(d: &mut Dec<'_>, dex: &Dex) -> Result<TeamSheet, CheckpointError> {
    let n_sets = d.u8()? as usize;
    if n_sets == 0 || n_sets > MAX_TEAM {
        return Err(CheckpointError::InvalidData("TeamSheet set count out of 1..=6"));
    }
    let mut sets = Vec::with_capacity(n_sets);
    for _ in 0..n_sets {
        let species = dec_species(d, dex)?;
        let level = d.u8()?;
        if !(1..=100).contains(&level) {
            return Err(CheckpointError::InvalidData("PokemonSet level out of 1..=100"));
        }
        let ability = dec_ability(d, dex)?;
        let item = d.opt(|d| dec_item(d, dex))?;
        let nature =
            Nature::ALL.get(d.u8()? as usize).copied().ok_or(CheckpointError::InvalidData("invalid Nature"))?;
        let investment = match d.u8()? {
            0 => {
                let mut evs = [0u8; 6];
                let mut ivs = [0u8; 6];
                evs.copy_from_slice(d.exact(6)?);
                ivs.copy_from_slice(d.exact(6)?);
                Investment::Evs { evs: Stats(evs), ivs: Stats(ivs) }
            }
            1 => {
                let mut sp = [0u8; 6];
                sp.copy_from_slice(d.exact(6)?);
                Investment::StatPoints(Stats(sp))
            }
            _ => return Err(CheckpointError::InvalidData("invalid Investment tag")),
        };
        let n_moves = d.u8()? as usize;
        if n_moves > MAX_MOVES {
            return Err(CheckpointError::InvalidData("PokemonSet moves too long"));
        }
        let mut moves = StackVec::new();
        for _ in 0..n_moves {
            moves.push(dec_move(d, dex)?);
        }
        let tera_type = d.opt(dec_type)?;
        let gender = d.opt(dec_gender)?;
        sets.push(PokemonSet { species, level, ability, item, nature, investment, moves, tera_type, gender });
    }
    let n_extras = d.u8()? as usize;
    if n_extras > MAX_TEAM {
        return Err(CheckpointError::InvalidData("TeamSheet extras too long"));
    }
    let mut extras = Vec::with_capacity(n_extras);
    for _ in 0..n_extras {
        let name = d.str()?;
        let shiny = d.bool()?;
        let happiness = d.opt(Dec::u8)?;
        let pokeball = d.str()?;
        let hp_type = d.opt(dec_type)?;
        let gigantamax = d.bool()?;
        let dynamax_level = d.opt(Dec::u8)?;
        extras.push(SetExtras { name, shiny, happiness, pokeball, hp_type, gigantamax, dynamax_level });
    }
    Ok(TeamSheet { team: Team { sets }, extras })
}

fn enc_changes(e: &mut Enc, c: &RequestChanges) {
    let RequestChanges { revealed, cleared_locked, cleared_disabled, updated, cant_undo } = c;
    let Revealed { trapped, disabled } = *revealed;
    for b in trapped {
        e.bool(b);
    }
    for b in disabled {
        e.u8(b);
    }
    for &b in cleared_locked {
        e.bool(b);
    }
    for &b in cleared_disabled {
        e.bool(b);
    }
    e.bool(*updated);
    e.bool(*cant_undo);
}

fn dec_changes(d: &mut Dec<'_>) -> Result<RequestChanges, CheckpointError> {
    let mut trapped = [false; MAX_ACTIVE];
    for t in &mut trapped {
        *t = d.bool()?;
    }
    let mut disabled = [0u8; MAX_ACTIVE];
    for x in &mut disabled {
        *x = d.u8()?;
    }
    let mut cleared_locked = [false; MAX_ACTIVE];
    for b in &mut cleared_locked {
        *b = d.bool()?;
    }
    let mut cleared_disabled = [false; MAX_ACTIVE];
    for b in &mut cleared_disabled {
        *b = d.bool()?;
    }
    let updated = d.bool()?;
    let cant_undo = d.bool()?;
    Ok(RequestChanges {
        revealed: Revealed { trapped, disabled },
        cleared_locked,
        cleared_disabled,
        updated,
        cant_undo,
    })
}

// `OwnTeam` is `#[non_exhaustive]` in another crate, so it can't be
// destructured without `..`. This fails to compile when it gets a second
// field, until `enc_own_team` and `dec_own_team` save that too.
const _: () = assert!(size_of::<OwnTeam>() == size_of::<StackVec<TeamMon, MAX_TEAM>>());

fn enc_own_team(e: &mut Enc, own: &OwnTeam) {
    e.u8(own.mons.len() as u8);
    for mon in own.mons.iter() {
        let TeamMon {
            species,
            level,
            gender,
            nature,
            item,
            ability,
            moves,
            max_pp,
            stats,
            tera_type,
            pp,
            pp_known,
            other_pp,
        } = mon;
        e.u16(species.0);
        e.u8(*level);
        e.opt(*gender, enc_gender);
        e.opt(*nature, |e, n| e.u8(n as u8));
        e.opt(*item, |e, id| e.u16(id.0));
        e.u16(ability.0);
        e.u8(moves.len() as u8);
        for &m in moves.iter() {
            e.u16(m.0);
        }
        e.bytes(max_pp);
        for &s in stats {
            e.u16(s);
        }
        e.opt(*tera_type, enc_type);
        e.bytes(pp);
        e.bool(*pp_known);
        for &slot in other_pp {
            e.opt(slot, |e, (m, p, mp)| {
                e.u16(m.0);
                e.u8(p);
                e.u8(mp);
            });
        }
    }
}

fn dec_own_team(d: &mut Dec<'_>, dex: &Dex) -> Result<OwnTeam, CheckpointError> {
    let n = d.u8()? as usize;
    if n > MAX_TEAM {
        return Err(CheckpointError::InvalidData("OwnTeam length > 6"));
    }
    let mut out = OwnTeam::default();
    for _ in 0..n {
        let species = dec_species(d, dex)?;
        let level = d.u8()?;
        let gender = d.opt(dec_gender)?;
        let nature = d.opt(|d| {
            Nature::ALL.get(d.u8()? as usize).copied().ok_or(CheckpointError::InvalidData("invalid Nature in OwnTeam"))
        })?;
        let item = d.opt(|d| dec_item(d, dex))?;
        let ability = dec_ability(d, dex)?;
        let n_moves = d.u8()? as usize;
        if n_moves > MAX_MOVES {
            return Err(CheckpointError::InvalidData("TeamMon moves too long"));
        }
        let mut moves = StackVec::new();
        for _ in 0..n_moves {
            moves.push(dec_move(d, dex)?);
        }
        let mut max_pp = [0u8; MAX_MOVES];
        max_pp.copy_from_slice(d.exact(MAX_MOVES)?);
        let mut stats = [0u16; 6];
        for s in &mut stats {
            *s = d.u16()?;
        }
        let tera_type = d.opt(dec_type)?;
        let mut pp = [0u8; MAX_MOVES];
        pp.copy_from_slice(d.exact(MAX_MOVES)?);
        let pp_known = d.bool()?;
        let mut other_pp = [None; MAX_MOVES];
        for slot in &mut other_pp {
            *slot = d.opt(|d| Ok((dec_move(d, dex)?, d.u8()?, d.u8()?)))?;
        }
        out.mons.push(TeamMon {
            species,
            level,
            gender,
            nature,
            item,
            ability,
            moves,
            max_pp,
            stats,
            tera_type,
            pp,
            pp_known,
            other_pp,
        });
    }
    Ok(out)
}

impl Game {
    /// Saves the complete battle and its Python wrapper state to a versioned
    /// byte checkpoint.
    pub fn checkpoint(&self) -> Vec<u8> {
        // Exhaustive destructuring: adding a field to `Game` fails to compile
        // here until it is explicitly saved or recomputed.
        let Game { battle, space: _, sheets, nicknames: _, shiny: _, players, changes, team } = self;

        let mut e = Enc::new();
        for sheet in sheets.iter() {
            enc_sheet(&mut e, sheet);
        }
        for p in players {
            e.str(p);
        }
        for c in changes {
            enc_changes(&mut e, c);
        }
        for own in team {
            enc_own_team(&mut e, own);
        }
        save_envelope(KIND_PYTHON_GAME, battle, &e.0)
    }

    /// Restores a [`Game`] saved by [`Game::checkpoint`].
    pub fn from_checkpoint(data: &[u8]) -> Result<Game, CheckpointError> {
        let (battle, extra) = load_envelope(KIND_PYTHON_GAME, data)?;
        let format = battle.format();
        let dex = format.dex;
        let mut d = Dec::new(extra);
        let sheets = [dec_sheet(&mut d, dex)?, dec_sheet(&mut d, dex)?];
        let players = [d.str()?, d.str()?];
        let changes = [dec_changes(&mut d)?, dec_changes(&mut d)?];
        let team = [dec_own_team(&mut d, dex)?, dec_own_team(&mut d, dex)?];
        d.finish()?;

        let space = Arc::new(ActionSpace::new(format));
        let nicknames = [sheets[0].nicknames(format), sheets[1].nicknames(format)];
        let shiny = [0, 1].map(|i| sheets[i].extras.iter().map(|e| e.shiny).collect());
        Ok(Game { battle, space, sheets: Arc::new(sheets), nicknames, shiny, players, changes, team })
    }
}

#[cfg(test)]
mod tests {
    use pikapro::{Format, PokemonSet, Seed, SideId, Team};
    use pikapro_data::gen9::{abilities, moves, species};
    use pikapro_protocol::TeamSheet;

    use super::*;

    #[test]
    fn preserves_refused_choices_and_remembered_pp() {
        // Wobbuffet with Shadow Tag traps Pikachu (hidden `maybeTrapped`),
        // then Pikachu's switch is refused (`[Unavailable choice]`), updating
        // `Game::changes`. Also check benched PP memory in `Game::team`.
        let format = Format::gen9_singles();
        let p1 = Team::new(vec![
            PokemonSet::new(species::PIKACHU).with_moves(&[moves::TACKLE]),
            PokemonSet::new(species::SNORLAX).with_moves(&[moves::TACKLE]),
        ]);
        let p2 = Team::new(vec![
            PokemonSet::new(species::WOBBUFFET).with_ability(abilities::SHADOW_TAG).with_moves(&[moves::SPLASH]),
        ]);
        let mut game = Game::new(format, [TeamSheet::new(p1), TeamSheet::new(p2)], Seed::fast(10), true).unwrap();
        game.players = ["Alice".into(), "Bob".into()];
        game.submit_text(SideId::P1, "move 1").unwrap();
        game.submit_text(SideId::P2, "move 1").unwrap();
        let err = game.submit_text(SideId::P1, "switch 2").unwrap_err();
        assert!(err.starts_with("[Unavailable choice]"), "{err}");

        let cp = game.checkpoint();
        let restored = Game::from_checkpoint(&cp).unwrap();

        assert_eq!(game.players, restored.players);
        assert_eq!(game.changes, restored.changes);
        assert_eq!(game.team, restored.team);
        assert_eq!(game.request_json(SideId::P1), restored.request_json(SideId::P1));
        assert!(restored.request_json(SideId::P1).contains("\"trapped\":true"));
        assert!(restored.request_json(SideId::P1).ends_with(",\"update\":true}"));

        // Rust-level Battle checkpoint is refused by Game::from_checkpoint and vice versa.
        assert_eq!(Game::from_checkpoint(&game.battle.checkpoint()).unwrap_err(), CheckpointError::NotACheckpoint);
        assert_eq!(pikapro::Battle::from_checkpoint(&cp).unwrap_err(), CheckpointError::NotACheckpoint);
    }
}
