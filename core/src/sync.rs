// SPDX-License-Identifier: GPL-3.0-only
//! Sync between the person's devices: one small record, `sync.txt`, of the games
//! grafted (repository, version, favourite, settings, collections), their mods and
//! where cloud saves go. Never game files, saves or keys.
//!
//! Sexport writes it whenever the library or the cloud settings change; the platform
//! carries it (SexOS: in the Leeloo Trousseau backup, sealed end to end, through
//! Passport) and puts another device's copy back in the same place. At start Sexport
//! reads it: games it lists that this device doesn't have show under "From your other
//! devices", ready to graft with their mods and settings, and cloud saves are set up
//! the same way if this device has none yet. They stay in the record until grafted or
//! forgotten, so syncing never drops another device's games.
use alloc::string::String;
use alloc::vec::Vec;

use crate::cloud;
use crate::library::Library;

/// Where the record is kept.
pub const SYNC: &str = "/data/sexport/sync.txt";
/// The largest record read.
pub const SYNC_MAX: u64 = 256 << 10;

/// The record: this device's games and mods, the ones from other devices not grafted
/// here, and the cloud settings.
pub fn to_text(here: &Library, elsewhere: &Library, cloud: &cloud::Settings) -> String {
    let mut lib = Library { games: Vec::new(), mods: Vec::new() };
    for g in here.games.iter().filter(|g| !g.is_system() && !g.repo.is_empty()) {
        let mut g = g.clone();
        // What only means something on this device stays here.
        g.played_ms = 0; g.last_played_ms = 0; g.sha256 = String::new(); g.size = 0;
        lib.games.push(g);
    }
    for g in &elsewhere.games { if lib.get(&g.id).is_none() { lib.games.push(g.clone()); } }
    for m in here.mods.iter().chain(elsewhere.mods.iter()) {
        if lib.get(&m.game).is_some() && !lib.mods.iter().any(|o| o.game == m.game && o.key == m.key) { lib.mods.push(m.clone()); }
    }
    let mut s = String::from("# Sexport sync 1: games, mods and cloud settings shared between your devices.\n");
    for line in cloud.to_text().lines().filter(|l| !l.starts_with('#')) { s.push_str("cloud."); s.push_str(line); s.push('\n'); }
    s.push_str(&lib.to_text());
    s
}

/// Reads a record: (its games and mods, its cloud settings).
pub fn parse(text: &str) -> (Library, cloud::Settings) {
    let mut c = String::new();
    for line in text.lines().take_while(|l| !l.starts_with('[')) {
        if let Some(rest) = line.strip_prefix("cloud.") { c.push_str(rest); c.push('\n'); }
    }
    let mut lib = Library::parse(text);
    lib.games.retain(|g| !g.repo.is_empty() && crate::release::repo_of(&g.repo).is_some());
    let games: Vec<String> = lib.games.iter().map(|g| g.id.clone()).collect();
    lib.mods.retain(|m| games.contains(&m.game));
    (lib, cloud::Settings::parse(&c))
}

/// The games (and their mods) in `synced` that `here` doesn't have.
pub fn elsewhere(here: &Library, synced: &Library) -> Library {
    let games: Vec<_> = synced.games.iter().filter(|g| here.get(&g.id).is_none()).cloned().collect();
    let mods = synced.mods.iter().filter(|m| games.iter().any(|g| g.id == m.game)).cloned().collect();
    Library { games, mods }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{Checked, Game};

    fn game(id: &str, repo: &str) -> Game {
        let mut g = Game::system(crate::catalog::find("driftspark").unwrap());
        g.id = id.into(); g.title = id.into(); g.repo = repo.into(); g.checked = Checked::GitHub; g.played_ms = 99; g.sha256 = "ab".into();
        g
    }

    #[test]
    fn a_record_carries_games_mods_and_cloud_but_not_device_facts() {
        let mut here = Library::default();
        let mut z = game("zelda64recomp", "Zelda64Recomp/Zelda64Recomp");
        z.prefs.collections = alloc::vec!["N64".into()];
        here.games.push(z);
        here.games.push(Game::system(crate::catalog::find("driftspark").unwrap()));
        here.mods.push(crate::mods::Mod { game: "zelda64recomp".into(), key: "github-a-b".into(), title: "B".into(), version: "1".into(),
            source: crate::mods::Source::GitHub("a/b".into()), files: alloc::vec!["b.nrm".into()], enabled: true, sha256: String::new(), checked: Checked::Unchecked, size: 0, added_ms: 0, needs: Vec::new() });
        let other = Library { games: alloc::vec![game("shipwright", "HarbourMasters/Shipwright")], mods: Vec::new() };
        let c = cloud::Settings { store: cloud::Store::from_text("github:me/saves").ok(), auto: true };
        let text = to_text(&here, &other, &c);
        let (lib, c2) = parse(&text);
        assert_eq!(c2, c);
        let ids: Vec<&str> = lib.games.iter().map(|g| g.id.as_str()).collect();
        assert_eq!(ids, ["zelda64recomp", "shipwright"], "system games stay out");
        assert_eq!((lib.games[0].played_ms, lib.games[0].sha256.as_str()), (0, ""));
        assert_eq!(lib.games[0].prefs.collections, ["N64"]);
        assert_eq!(lib.mods.len(), 1);
        // On a device with only Zelda, Ship of Harkinian is from elsewhere.
        let mut fresh = Library::default();
        fresh.games.push(game("zelda64recomp", "Zelda64Recomp/Zelda64Recomp"));
        let e = elsewhere(&fresh, &lib);
        assert_eq!(e.games.len(), 1);
        assert_eq!(e.games[0].id, "shipwright");
        assert!(e.mods.is_empty());
        // A damaged record gives nothing rather than a bad game.
        assert!(parse("[game]\nid=../x\nrepo=a/b\n").0.games.is_empty());
        assert!(parse("[game]\nid=x\nrepo=not a repo\n").0.games.is_empty());
    }
}
