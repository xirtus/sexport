// SPDX-License-Identifier: GPL-3.0-only
//! The shared driver against a pretend system: files in memory and canned replies
//! from GitHub and Thunderstore. A game grafts from its release to the library, a
//! Thunderstore mod grafts with the mod it needs, switches off and on, and prunes.
use std::collections::{BTreeMap, VecDeque};

use sexport_ui::app::{Do, Page};
use sexport_ui::disk::{self, Disk, MemDisk};
use sexport_ui::driver::{Driver, GameEvent, NetEvent, Platform};
use sexport_ui::library::{self, Game, Library, Runs};
use weft::{Strings, Theme, Ui};

struct Fake {
    disk: MemDisk,
    ticks: std::cell::Cell<u64>,
    /// url -> (status, location, body)
    replies: BTreeMap<String, (u16, Option<String>, Vec<u8>)>,
    events: VecDeque<NetEvent>,
    asked: Vec<String>,
    log: Vec<String>,
}

impl Fake {
    fn new() -> Fake { Fake { disk: MemDisk::new(), ticks: 0.into(), replies: BTreeMap::new(), events: VecDeque::new(), asked: Vec::new(), log: Vec::new() } }
    fn reply(&mut self, url: &str, body: &[u8]) { self.replies.insert(url.into(), (200, None, body.to_vec())); }
    fn redirect(&mut self, url: &str, to: &str) { self.replies.insert(url.into(), (302, Some(to.into()), Vec::new())); }
}

impl Platform for Fake {
    fn disk(&mut self) -> &mut dyn Disk { &mut self.disk }
    fn ticks_ms(&self) -> u64 { let t = self.ticks.get() + 1; self.ticks.set(t); t }
    fn civil_ms(&self) -> u64 { 1_764_844_903_000 }
    fn log(&mut self, line: &str) { self.log.push(line.into()); }
    fn net_start(&mut self, url: &str, _api: bool, max: usize) -> Result<(), String> {
        self.asked.push(url.into());
        let Some((status, location, body)) = self.replies.get(url).cloned() else { return Err(format!("no reply for {url}")) };
        if body.len() > max { return Err("too large".into()); }
        self.events = VecDeque::from([NetEvent::Pending, NetEvent::Head { status, location, length: Some(body.len() as u64) }]);
        for c in body.chunks(1000) { self.events.push_back(NetEvent::Bytes(c.to_vec())); }
        self.events.push_back(NetEvent::End);
        Ok(())
    }
    fn net_poll(&mut self) -> NetEvent { self.events.pop_front().unwrap_or(NetEvent::Pending) }
    fn net_cancel(&mut self) { self.events.clear(); }
    fn net_quiet(&self) -> bool { false }
    fn launch(&mut self, _g: &Game, path: &str) -> Result<(), String> { self.log.push(format!("launch {path}")); Ok(()) }
    fn game_event(&mut self) -> Option<GameEvent> { Some(GameEvent::Ended) }
    fn import(&mut self, _to: &str, _max: u64) -> Result<bool, String> { Ok(false) }
    fn export(&mut self, _from: &str, _name: &str) -> Result<bool, String> { Ok(false) }
    fn show_folder(&mut self, _path: &str) -> bool { true }
    fn decode_image(&mut self, _bytes: &[u8]) -> Option<(usize, usize, Vec<u32>)> { None }
}

fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut b = sex_archive::ArchiveBuilder::new(sex_archive::OutputFormat::Zip);
    for (n, data) in files { b.add_file(n, data.len() as u64, 0, *data).unwrap(); }
    let mut out = Vec::new();
    b.write(&mut out, &mut sex_archive::no_progress).unwrap();
    out
}

fn run(dr: &mut Driver, ui: &mut Ui, p: &mut Fake) {
    for _ in 0..10_000 {
        if !dr.busy() { return; }
        if dr.wants_unpack() { dr.unpack(ui, p); } else { dr.tick(ui, p); }
    }
    panic!("the jobs never finished: {:?}", dr.s.queue.jobs.iter().map(|j| (j.id.clone(), j.words())).collect::<Vec<_>>());
}

fn zelda_library(p: &mut Fake) {
    let mut g = Game::system(sexport_ui::catalog::find("driftspark").unwrap());
    g.id = "zelda64recomp".into(); g.title = "Zelda 64: Recompiled".into(); g.repo = "Zelda64Recomp/Zelda64Recomp".into();
    g.checked = library::Checked::GitHub; g.runs = Runs::Crossdress; g.program = "Zelda64Recompiled".into(); g.version = "v1.2.0".into();
    let lib = Library { games: vec![g], mods: Vec::new() };
    disk::mkdirs(&mut p.disk, library::ROOT).unwrap();
    disk::write_all(&mut p.disk, library::LIBRARY, lib.to_text().as_bytes()).unwrap();
}

#[test]
fn a_game_grafts_from_its_release_and_plays() {
    let mut ui = Ui::new(1280, 2400, Theme::dark(), Strings::new("en"));
    let mut p = Fake::new();
    let mut dr = Driver::start(&mut ui, &mut p);
    let program = b"\x7fELF-pretend";
    let z = zip(&[("Game/game", program), ("Game/sexport.txt", b"program=game\n")]);
    let hash = sexport_ui::verify::hex(&sexport_ui::verify::sha256(&z));
    let file = "https://github.com/a/b/releases/download/v1/b-sexos-x86_64.zip";
    p.reply("https://api.github.com/repos/a/b/releases/latest", format!(r#"{{"tag_name":"v1","assets":[{{"name":"b-sexos-x86_64.zip","size":{},"browser_download_url":"{file}","digest":"sha256:{hash}"}}]}}"#, z.len()).as_bytes());
    p.redirect(file, "https://objects.githubusercontent.com/b.zip");
    p.reply("https://objects.githubusercontent.com/b.zip", &z);
    dr.act(&mut ui, &mut p, Do::Graft { id: "b".into(), title: "B".into(), repo: "a/b".into() });
    run(&mut dr, &mut ui, &mut p);
    let g = dr.s.library.get("b").expect("grafted").clone();
    assert_eq!((g.runs, g.program.as_str(), g.checked), (Runs::Here, "game", library::Checked::GitHub));
    assert_eq!(disk::read_all(&mut p.disk, "/data/sexport/games/b/game", 100).unwrap(), program);
    // The library was written: a fresh start reads it back.
    let again = Driver::start(&mut ui, &mut p);
    assert!(again.s.library.get("b").is_some());
    // Play, then the game ends: play time and last played are kept.
    dr.act(&mut ui, &mut p, Do::Play("b".into()));
    assert!(p.log.iter().any(|l| l == "launch /data/sexport/games/b/game"));
    dr.tick(&mut ui, &mut p);
    assert!(!dr.playing());
    assert_eq!(dr.s.library.get("b").unwrap().last_played_ms, 1_764_844_903_000);
}

const LIST: &str = r#"[
  {"name":"Audio_API","full_name":"MAA-Audio_API","owner":"MAA","is_deprecated":false,"has_nsfw_content":false,"categories":[],
   "versions":[{"version_number":"1.2.0","description":"Sound for other mods","download_url":"https://thunderstore.io/package/download/MAA/Audio_API/1.2.0/","dependencies":[],"downloads":500,"file_size":10,"is_active":true}]},
  {"name":"Jackie_Mod","full_name":"Big-Jackie_Mod","owner":"Big","is_deprecated":false,"has_nsfw_content":false,"categories":[],
   "versions":[{"version_number":"1.0.6","description":"A friend","download_url":"https://thunderstore.io/package/download/Big/Jackie_Mod/1.0.6/","dependencies":["MAA-Audio_API-1.2.0"],"downloads":100,"file_size":10,"is_active":true}]}
]"#;

#[test]
fn a_thunderstore_mod_grafts_with_what_it_needs_then_switches_and_prunes() {
    let mut ui = Ui::new(1280, 2400, Theme::dark(), Strings::new("en"));
    let mut p = Fake::new();
    zelda_library(&mut p);
    let mut dr = Driver::start(&mut ui, &mut p);
    p.reply("https://thunderstore.io/c/zelda-64-recompiled/api/v1/package/", LIST.as_bytes());
    p.reply("https://thunderstore.io/package/download/MAA/Audio_API/1.2.0/", &zip(&[("manifest.json", b"{}"), ("icon.png", b"x"), ("audio_api.nrm", b"NRM-A")]));
    p.reply("https://thunderstore.io/package/download/Big/Jackie_Mod/1.0.6/", &zip(&[("manifest.json", b"{}"), ("mods/jackie.nrm", b"NRM-J"), ("textures/jackie.rtz", b"RTZ")]));
    // Opening the Mods page asks for the community's list.
    let out = dr.s.open(&mut ui, Page::Mods("zelda64recomp".into()));
    assert_eq!(out, vec![Do::LoadMods("zelda64recomp".into())]);
    for d in out { dr.act(&mut ui, &mut p, d); }
    run(&mut dr, &mut ui, &mut p);
    assert_eq!(dr.s.mod_lists["zelda64recomp"].len(), 2);
    assert!(dr.s.queue.jobs.is_empty(), "the list's job leaves the queue");
    assert!(dr.s.buttons(&ui).iter().any(|(_, l)| l == "Graft"));
    // Graft the mod: the one it needs comes first.
    dr.act(&mut ui, &mut p, Do::GraftMod { game: "zelda64recomp".into(), package: "Big-Jackie_Mod".into() });
    run(&mut dr, &mut ui, &mut p);
    let keys: Vec<_> = dr.s.library.mods.iter().map(|m| m.key.as_str()).collect();
    assert_eq!(keys, ["MAA-Audio_API", "Big-Jackie_Mod"]);
    let j = dr.s.library.mods.iter().find(|m| m.key == "Big-Jackie_Mod").unwrap().clone();
    assert_eq!(j.files, ["jackie.nrm", "jackie.rtz"]);
    assert_eq!(j.needs, ["MAA-Audio_API"]);
    assert_eq!(j.version, "1.0.6");
    let mods = "/data/sexport/games/zelda64recomp/mods";
    assert_eq!(disk::read_all(&mut p.disk, &format!("{mods}/jackie.nrm"), 100).unwrap(), b"NRM-J");
    assert!(p.disk.size(&format!("{mods}/audio_api.nrm")).is_some());
    // Off and on again.
    dr.act(&mut ui, &mut p, Do::ToggleMod { game: "zelda64recomp".into(), key: "Big-Jackie_Mod".into(), on: false });
    assert!(p.disk.size(&format!("{mods}/jackie.nrm.off")).is_some());
    assert!(!dr.s.library.mods.iter().find(|m| m.key == "Big-Jackie_Mod").unwrap().enabled);
    let reread = Driver::start(&mut ui, &mut p);
    assert!(!reread.s.library.mods.iter().find(|m| m.key == "Big-Jackie_Mod").unwrap().enabled, "the library keeps it off");
    dr.act(&mut ui, &mut p, Do::ToggleMod { game: "zelda64recomp".into(), key: "Big-Jackie_Mod".into(), on: true });
    assert!(p.disk.size(&format!("{mods}/jackie.nrm")).is_some());
    // The page shows both, each with a switch, and Grafted where the version matches.
    assert!(dr.s.buttons(&ui).iter().filter(|(_, l)| l == "Prune…").count() == 2);
    // Prune.
    dr.act(&mut ui, &mut p, Do::PruneMod { game: "zelda64recomp".into(), key: "Big-Jackie_Mod".into() });
    assert!(p.disk.size(&format!("{mods}/jackie.nrm")).is_none());
    assert_eq!(dr.s.library.mods.len(), 1);
    // Pruning the game takes its mods out of the library too.
    dr.act(&mut ui, &mut p, Do::Prune("zelda64recomp".into()));
    assert!(dr.s.library.mods.is_empty());
}

#[test]
fn a_mod_from_github_and_one_from_an_address() {
    let mut ui = Ui::new(1280, 2400, Theme::dark(), Strings::new("en"));
    let mut p = Fake::new();
    zelda_library(&mut p);
    let mut dr = Driver::start(&mut ui, &mut p);
    let nrm = b"NRM-G";
    let hash = sexport_ui::verify::hex(&sexport_ui::verify::sha256(nrm));
    p.reply("https://api.github.com/repos/m/cool/releases/latest", format!(r#"{{"tag_name":"v2","assets":[
        {{"name":"Source code.zip","size":1,"browser_download_url":"https://github.com/m/cool/archive/v2.zip"}},
        {{"name":"cool.nrm","size":{},"browser_download_url":"https://github.com/m/cool/releases/download/v2/cool.nrm","digest":"sha256:{hash}"}}]}}"#, nrm.len()).as_bytes());
    p.reply("https://github.com/m/cool/releases/download/v2/cool.nrm", nrm);
    dr.act(&mut ui, &mut p, Do::ModFromGitHub { game: "zelda64recomp".into(), repo: "m/cool".into() });
    run(&mut dr, &mut ui, &mut p);
    let m = dr.s.library.mods[0].clone();
    assert_eq!((m.key.as_str(), m.version.as_str(), m.checked, m.files.clone()), ("m-cool", "v2", library::Checked::GitHub, vec!["cool.nrm".to_string()]));
    // Update: the same tag again says it is up to date and changes nothing.
    dr.act(&mut ui, &mut p, Do::UpdateMod { game: "zelda64recomp".into(), key: "m-cool".into() });
    run(&mut dr, &mut ui, &mut p);
    assert!(dr.s.queue.jobs[0].up_to_date);
    // An address whose file isn't a kind the game loads is refused, and nothing stays.
    p.reply("https://example.org/files/thing.txt", b"text");
    dr.act(&mut ui, &mut p, Do::ModFromUrl { game: "zelda64recomp".into(), url: "https://example.org/files/thing.txt".into() });
    run(&mut dr, &mut ui, &mut p);
    assert!(dr.s.queue.jobs[0].words().contains("isn't a kind of file"), "{}", dr.s.queue.jobs[0].words());
    assert_eq!(dr.s.library.mods.len(), 1);
    assert!(disk::walk(&mut p.disk, library::DOWNLOADS).is_empty());
}
