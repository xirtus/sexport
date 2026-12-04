// SPDX-License-Identifier: GPL-3.0-only
//! The library: every grafted game, kept as plain text in Sexport's folder so a
//! person (or Qlue) can read it.
//!
//! ```text
//! [game]
//! id=zelda64recomp
//! title=Zelda 64: Recompiled
//! version=v1.2.0
//! ...
//! ```
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const ROOT: &str = "/data/sexport";
pub const LIBRARY: &str = "/data/sexport/library.txt";
pub const GAMES: &str = "/data/sexport/games";
pub const DOWNLOADS: &str = "/data/sexport/downloads";
pub const BACKUPS: &str = "/data/sexport/backups";
pub const COVERS: &str = "/data/sexport/covers";

/// How the download was checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checked {
    /// Matched the SHA-256 GitHub lists for the release file.
    GitHub,
    /// Matched the developer's own checksum file in the release.
    Sums,
    /// The release offers no checksum: only the secure connection vouches for it.
    Unchecked,
    /// Came with SexOS.
    System,
}

impl Checked {
    pub fn word(self) -> &'static str { match self { Checked::GitHub => "github", Checked::Sums => "sums", Checked::Unchecked => "unchecked", Checked::System => "system" } }
    pub fn from_word(w: &str) -> Checked { match w { "github" => Checked::GitHub, "sums" => Checked::Sums, "system" => Checked::System, _ => Checked::Unchecked } }
    pub fn words(self) -> &'static str {
        match self {
            Checked::GitHub => "SHA-256 matches the one GitHub lists for this release",
            Checked::Sums => "SHA-256 matches the developer's checksum file",
            Checked::Unchecked => "The release lists no checksum; downloaded over a secure connection only",
            Checked::System => "Part of SexOS",
        }
    }
}

/// What a game needs before it can start here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runs {
    /// A SexOS program: Play starts it.
    Here,
    /// A Linux build: it runs once Crossdress carries games (Vulkan graphics first).
    Crossdress,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Game {
    pub id: String,
    pub title: String,
    /// GitHub `owner/name`, empty for a game that came with SexOS.
    pub repo: String,
    pub system: String,
    /// Release tag.
    pub version: String,
    /// The release file it came from.
    pub asset: String,
    pub runs: Runs,
    /// The program to start: a /bin name (`driftspark`) or a path in its folder.
    pub program: String,
    /// The game's save folder, relative to its own folder.
    pub saves: String,
    pub sha256: String,
    pub checked: Checked,
    pub size: u64,
    pub added_ms: u64,
    pub played_ms: u64,
    pub last_played_ms: u64,
    pub favourite: bool,
    /// The person's settings for this game.
    pub prefs: Prefs,
}

/// Per-game settings, as Steam's game Properties.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefs {
    /// Start without a title bar, filling the screen.
    pub fullscreen: bool,
    /// Words given to the game's program when it starts.
    pub args: String,
    /// The person's collections this game is in.
    pub collections: Vec<String>,
}
impl Default for Prefs {
    fn default() -> Prefs { Prefs { fullscreen: true, args: String::new(), collections: Vec::new() } }
}

/// A collection name: what the person typed, trimmed, without commas or line breaks.
pub fn collection_name(s: &str) -> Option<String> {
    let t: String = s.chars().filter(|c| *c != ',' && !c.is_control()).collect::<String>().trim().chars().take(40).collect();
    (!t.is_empty()).then_some(t)
}

impl Game {
    pub fn folder(&self) -> String { crate::disk::join(GAMES, &self.id) }
    pub fn saves_folder(&self) -> String { crate::disk::join(&self.folder(), &self.saves) }
    pub fn backups_folder(&self) -> String { crate::disk::join(BACKUPS, &self.id) }
    pub fn is_system(&self) -> bool { self.checked == Checked::System }
    /// The game that came with SexOS for `port`.
    pub fn system(port: &crate::catalog::Port) -> Game {
        Game { id: port.id.into(), title: port.title.into(), repo: String::new(), system: port.system.into(), version: "SexOS".into(), asset: String::new(),
            runs: Runs::Here, program: port.program.into(), saves: "saves".into(), sha256: String::new(), checked: Checked::System, size: 0,
            added_ms: 0, played_ms: 0, last_played_ms: 0, favourite: false, prefs: Prefs::default() }
    }
    pub fn in_collection(&self, name: &str) -> bool { self.prefs.collections.iter().any(|c| c == name) }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Library { pub games: Vec<Game>, pub mods: Vec<crate::mods::Mod> }

/// Keeps a value on one line.
fn clean(v: &str) -> String { v.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect() }

impl Library {
    pub fn get(&self, id: &str) -> Option<&Game> { self.games.iter().find(|g| g.id == id) }
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Game> { self.games.iter_mut().find(|g| g.id == id) }
    /// Every collection any game is in, by name.
    pub fn collections(&self) -> Vec<String> {
        let mut v: Vec<String> = self.games.iter().flat_map(|g| g.prefs.collections.iter().cloned()).collect();
        v.sort_by_key(|c| c.to_lowercase());
        v.dedup();
        v
    }
    /// Adds the game or replaces the one with its id, keeping play time, favourite and settings.
    pub fn put(&mut self, mut g: Game) {
        match self.get_mut(&g.id) {
            Some(old) => { g.played_ms = old.played_ms; g.last_played_ms = old.last_played_ms; g.favourite = old.favourite; g.prefs = core::mem::take(&mut old.prefs); *old = g; }
            None => self.games.push(g),
        }
    }
    /// Takes the game out, and its mods with it.
    pub fn remove(&mut self, id: &str) -> Option<Game> { let i = self.games.iter().position(|g| g.id == id)?; self.mods.retain(|m| m.game != id); Some(self.games.remove(i)) }
    /// The game's mods, in the order they were added.
    pub fn mods_of<'a>(&'a self, game: &'a str) -> impl Iterator<Item = &'a crate::mods::Mod> + 'a { self.mods.iter().filter(move |m| m.game == game) }
    pub fn mod_mut(&mut self, game: &str, key: &str) -> Option<&mut crate::mods::Mod> { self.mods.iter_mut().find(|m| m.game == game && m.key == key) }
    /// Adds the mod or replaces the one with its key, keeping whether it was switched on.
    pub fn put_mod(&mut self, m: crate::mods::Mod) {
        match self.mods.iter_mut().find(|o| o.game == m.game && o.key == m.key) { Some(o) => *o = m, None => self.mods.push(m) }
    }
    pub fn remove_mod(&mut self, game: &str, key: &str) -> Option<crate::mods::Mod> { let i = self.mods.iter().position(|m| m.game == game && m.key == key)?; Some(self.mods.remove(i)) }
    /// Games in the order the library shows them: favourites, then last played, then by title.
    pub fn sorted(&self) -> Vec<&Game> {
        let mut v: Vec<&Game> = self.games.iter().collect();
        v.sort_by(|a, b| b.favourite.cmp(&a.favourite).then(b.last_played_ms.cmp(&a.last_played_ms)).then(a.title.to_lowercase().cmp(&b.title.to_lowercase())));
        v
    }

    pub fn to_text(&self) -> String {
        let mut s = String::from("# Sexport library. One [game] per grafted game, one [mod] per mod.\n");
        for g in &self.games {
            let lines: [(&str, String); 20] = [
                ("id", g.id.clone()), ("title", g.title.clone()), ("repo", g.repo.clone()), ("system", g.system.clone()),
                ("version", g.version.clone()), ("asset", g.asset.clone()),
                ("runs", match g.runs { Runs::Here => "here", Runs::Crossdress => "crossdress" }.into()),
                ("program", g.program.clone()), ("saves", g.saves.clone()), ("sha256", g.sha256.clone()),
                ("checked", g.checked.word().into()), ("size", g.size.to_string()), ("added", g.added_ms.to_string()),
                ("played", g.played_ms.to_string()), ("last", g.last_played_ms.to_string()),
                ("favourite", (g.favourite as u8).to_string()), ("fullscreen", (g.prefs.fullscreen as u8).to_string()),
                ("args", g.prefs.args.clone()), ("collections", g.prefs.collections.join(",")), ("end", String::new()),
            ];
            s.push_str("\n[game]\n");
            for (k, v) in lines.iter().filter(|(k, _)| *k != "end") { s.push_str(k); s.push('='); s.push_str(&clean(v)); s.push('\n'); }
        }
        s.push_str(&crate::mods::to_text(&self.mods));
        s
    }

    /// Reads the text back; damaged entries (no id) are left out.
    pub fn parse(text: &str) -> Library {
        let mut games = Vec::new();
        let mut cur: Option<Game> = None;
        let blank = || Game { id: String::new(), title: String::new(), repo: String::new(), system: String::new(), version: String::new(), asset: String::new(),
            runs: Runs::Crossdress, program: String::new(), saves: "saves".into(), sha256: String::new(), checked: Checked::Unchecked, size: 0,
            added_ms: 0, played_ms: 0, last_played_ms: 0, favourite: false, prefs: Prefs::default() };
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') { if let Some(g) = cur.take() { games.push(g); } if line == "[game]" { cur = Some(blank()); } continue; }
            let (Some(g), Some((k, v))) = (cur.as_mut(), line.split_once('=')) else { continue };
            let n = || v.parse::<u64>().unwrap_or(0);
            match k {
                "id" => g.id = v.into(), "title" => g.title = v.into(), "repo" => g.repo = v.into(), "system" => g.system = v.into(),
                "version" => g.version = v.into(), "asset" => g.asset = v.into(),
                "runs" => g.runs = if v == "here" { Runs::Here } else { Runs::Crossdress },
                "program" => g.program = v.into(), "saves" => g.saves = v.into(), "sha256" => g.sha256 = v.into(),
                "checked" => g.checked = Checked::from_word(v), "size" => g.size = n(), "added" => g.added_ms = n(),
                "played" => g.played_ms = n(), "last" => g.last_played_ms = n(), "favourite" => g.favourite = v == "1",
                "fullscreen" => g.prefs.fullscreen = v != "0", "args" => g.prefs.args = v.into(),
                "collections" => g.prefs.collections = v.split(',').filter_map(collection_name).collect(),
                _ => {}
            }
        }
        if let Some(g) = cur { games.push(g); }
        // An id names a folder: only plain names, never a path.
        games.retain(|g| !g.id.is_empty() && g.id.len() <= 64 && g.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
        games.retain(|g| !g.saves.split('/').any(|p| p == ".."));
        let mut mods = crate::mods::parse(text);
        mods.retain(|m| games.iter().any(|g| g.id == m.game));
        Library { games, mods }
    }
}

/// `days` since 1970-01-01 as (year, month, day) (Howard Hinnant's civil_from_days).
pub fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

/// `2026-12-04 10:41` from milliseconds since the epoch (UTC).
pub fn stamp(ms: u64) -> String {
    let s = ms / 1000;
    let (y, m, d) = civil((s / 86_400) as i64);
    alloc::format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", s / 3600 % 24, s / 60 % 60)
}

/// `3 h 12 min`, `45 min`, `under a minute`.
pub fn play_time(ms: u64) -> String {
    let min = ms / 60_000;
    match (min / 60, min % 60) {
        (0, 0) => "under a minute".into(),
        (0, m) => alloc::format!("{m} min"),
        (h, 0) => alloc::format!("{h} h"),
        (h, m) => alloc::format!("{h} h {m} min"),
    }
}

/// `1.4 GB`, `320 MB`, `12 KB`.
pub fn size(bytes: u64) -> String {
    const K: u64 = 1000;
    match bytes {
        b if b >= K * K * K => alloc::format!("{}.{} GB", b / (K * K * K), b / (K * K * 100) % 10),
        b if b >= K * K => alloc::format!("{} MB", b / (K * K)),
        b if b >= K => alloc::format!("{} KB", b / K),
        b => alloc::format!("{b} bytes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn library_text_round_trips() {
        let mut lib = Library::default();
        let mut g = Game::system(crate::catalog::find("driftspark").unwrap());
        g.played_ms = 90 * 60_000;
        lib.put(g.clone());
        let mut z = g.clone();
        z.id = "zelda64recomp".into(); z.title = "Zelda\n64".into(); z.runs = Runs::Crossdress; z.checked = Checked::GitHub; z.favourite = true;
        z.prefs = Prefs { fullscreen: false, args: "--no-intro".into(), collections: vec!["N64".into(), "Zelda, all".into()] };
        lib.put(z);
        let back = Library::parse(&lib.to_text());
        assert_eq!(back.games.len(), 2);
        assert_eq!(back.get("zelda64recomp").unwrap().title, "Zelda 64");
        let zp = &back.get("zelda64recomp").unwrap().prefs;
        assert_eq!((zp.fullscreen, zp.args.as_str()), (false, "--no-intro"));
        // A comma inside a name splits it: names are made with `collection_name`, which drops commas.
        assert_eq!(zp.collections, ["N64", "Zelda", "all"]);
        assert_eq!(back.collections(), ["all", "N64", "Zelda"]);
        assert!(back.get("driftspark").unwrap().prefs.fullscreen);
        assert_eq!(back.get("driftspark").unwrap(), &g);
        assert_eq!(back.sorted()[0].id, "zelda64recomp");
        // Replacing keeps play time.
        let mut lib = back;
        let mut again = g.clone(); again.played_ms = 0; again.version = "v2".into();
        lib.put(again);
        assert_eq!(lib.get("driftspark").unwrap().played_ms, 90 * 60_000);
    }
    #[test]
    fn refuses_ids_that_are_paths() {
        let lib = Library::parse("[game]\nid=../../etc\n[game]\nid=ok\nsaves=../x\n[game]\nid=fine\n");
        assert_eq!(lib.games.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), ["fine"]);
    }
    #[test]
    fn words_for_time_and_size() {
        assert_eq!(stamp(1_764_844_903_000), "2025-12-04 10:41");
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(play_time(3 * 3_600_000 + 12 * 60_000), "3 h 12 min");
        assert_eq!(play_time(1000), "under a minute");
        assert_eq!(size(1_400_000_000), "1.4 GB");
        assert_eq!(size(320_000_000), "320 MB");
    }
}
