// SPDX-License-Identifier: GPL-3.0-only
//! The shared driver against a pretend system: files in memory and canned replies
//! from GitHub and Thunderstore. A game grafts from its release to the library, a
//! Thunderstore mod grafts with the mod it needs, switches off and on, and prunes.
use std::collections::{BTreeMap, VecDeque};

use sexport_ui::app::{Do, Page};
use sexport_ui::disk::{self, Disk, MemDisk};
use sexport_ui::driver::{Driver, GameEvent, NetEvent, Platform};
use sexport_ui::library::{self, Game, Library, Runs};
use sexport_ui::net::{Method, Request};
use weft::{Strings, Theme, Ui};

struct Fake {
    disk: MemDisk,
    ticks: std::cell::Cell<u64>,
    /// url -> (status, location, body)
    replies: BTreeMap<String, (u16, Option<String>, Vec<u8>)>,
    events: VecDeque<NetEvent>,
    asked: Vec<String>,
    log: Vec<String>,
    dav: BTreeMap<String, Vec<u8>>,
    /// What the Open box gives next.
    pick: Option<Vec<u8>>,
}

impl Fake {
    fn new() -> Fake { Fake { disk: MemDisk::new(), ticks: 0.into(), replies: BTreeMap::new(), events: VecDeque::new(), asked: Vec::new(), log: Vec::new(), dav: BTreeMap::new(), pick: None } }
    fn reply(&mut self, url: &str, body: &[u8]) { self.replies.insert(url.into(), (200, None, body.to_vec())); }
    fn redirect(&mut self, url: &str, to: &str) { self.replies.insert(url.into(), (302, Some(to.into()), Vec::new())); }
}

impl Platform for Fake {
    fn disk(&mut self) -> &mut dyn Disk { &mut self.disk }
    fn ticks_ms(&self) -> u64 { let t = self.ticks.get() + 1; self.ticks.set(t); t }
    fn civil_ms(&self) -> u64 { 1_764_844_903_000 }
    fn log(&mut self, line: &str) { self.log.push(line.into()); }
    fn net_start(&mut self, r: &Request) -> Result<(), String> {
        let url = r.url.as_str();
        self.asked.push(match &r.secret { Some(s) => format!("{}{url} [{}]", if r.method == Method::Put { "PUT " } else { "" }, s.header), None => url.into() });
        // A pretend WebDAV folder: PUT keeps the body, GET gives it back or 404.
        if url.starts_with("https://dav.test/") {
            let (status, body) = match r.method {
                Method::Put => { self.dav.insert(url.into(), r.body.clone()); (201, Vec::new()) }
                Method::Get => match self.dav.get(url) { Some(b) => (200, b.clone()), None => (404, Vec::new()) },
            };
            self.events = VecDeque::from([NetEvent::Head { status, location: None, length: Some(body.len() as u64) }, NetEvent::Bytes(body), NetEvent::End]);
            return Ok(());
        }
        let max = r.max;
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
    fn import(&mut self, to: &str, _max: u64) -> Result<bool, String> {
        match self.pick.take() { Some(b) => disk::write_all(&mut self.disk, to, &b).map(|_| true), None => Ok(false) }
    }
    fn export(&mut self, _from: &str, _name: &str) -> Result<bool, String> { Ok(false) }
    fn show_folder(&mut self, _path: &str) -> bool { true }
    fn decode_image(&mut self, _bytes: &[u8]) -> Option<(usize, usize, Vec<u32>)> { None }
    fn fullscreen(&mut self, on: bool) { self.log.push(format!("fullscreen {on}")); }
    fn seal(&mut self, from: &str, to: &str) -> Result<(), String> {
        let mut data = b"SEALED:".to_vec();
        data.extend(disk::read_all(&mut self.disk, from, 1 << 30)?);
        disk::write_all(&mut self.disk, to, &data)
    }
    fn open(&mut self, from: &str, to: &str) -> Result<(), String> {
        let data = disk::read_all(&mut self.disk, from, 1 << 30)?;
        let plain = data.strip_prefix(b"SEALED:").ok_or("not sealed")?;
        disk::write_all(&mut self.disk, to, plain)
    }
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
    assert_eq!(dr.s.mod_lists["zelda64recomp~list-thunderstore"].len(), 2);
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
    dr.act(&mut ui, &mut p, Do::AddMod { game: "zelda64recomp".into(), link: "https://github.com/m/cool".into() });
    run(&mut dr, &mut ui, &mut p);
    let m = dr.s.library.mods[0].clone();
    assert_eq!((m.key.as_str(), m.version.as_str(), m.checked, m.files.clone()), ("m-cool", "v2", library::Checked::GitHub, vec!["cool.nrm".to_string()]));
    // Update: the same tag again says it is up to date and changes nothing.
    dr.act(&mut ui, &mut p, Do::UpdateMod { game: "zelda64recomp".into(), key: "m-cool".into() });
    run(&mut dr, &mut ui, &mut p);
    assert!(dr.s.queue.jobs[0].up_to_date);
    // An address whose file isn't a kind the game loads is refused, and nothing stays.
    p.reply("https://example.org/files/thing.txt", b"text");
    dr.act(&mut ui, &mut p, Do::AddMod { game: "zelda64recomp".into(), link: "https://example.org/files/thing.txt".into() });
    run(&mut dr, &mut ui, &mut p);
    assert!(dr.s.queue.jobs[0].words().contains("isn't a kind of file"), "{}", dr.s.queue.jobs[0].words());
    assert_eq!(dr.s.library.mods.len(), 1);
    assert!(disk::walk(&mut p.disk, library::DOWNLOADS).is_empty());
}

fn ship_library(p: &mut Fake) {
    let mut g = Game::system(sexport_ui::catalog::find("driftspark").unwrap());
    g.id = "shipwright".into(); g.title = "Ship of Harkinian".into(); g.repo = "HarbourMasters/Shipwright".into();
    g.checked = library::Checked::GitHub; g.runs = Runs::Crossdress; g.program = "soh.elf".into(); g.version = "9.0".into();
    disk::mkdirs(&mut p.disk, library::ROOT).unwrap();
    disk::write_all(&mut p.disk, library::LIBRARY, Library { games: vec![g], mods: Vec::new() }.to_text().as_bytes()).unwrap();
}

#[test]
fn gamebanana_lists_and_grafts_and_nexus_asks_with_the_keychain() {
    let mut ui = Ui::new(1280, 2400, Theme::dark(), Strings::new("en"));
    let mut p = Fake::new();
    ship_library(&mut p);
    let mut dr = Driver::start(&mut ui, &mut p);
    p.reply("https://gamebanana.com/apiv11/Mod/Index?_nPage=1&_nPerpage=50&_aFilters%5BGeneric_Game%5D=16121",
        br#"{"_aRecords":[{"_idRow":4242,"_sName":"Classic Link","_aSubmitter":{"_sName":"Zora"},"_nViewCount":10,"_nLikeCount":2,"_tsDateModified":1764844903}]}"#);
    p.reply("https://gamebanana.com/apiv11/Mod/4242?_csvProperties=_idRow,_sName,_sVersion,_aFiles,_aSubmitter,_tsDateModified",
        br#"{"_idRow":4242,"_sName":"Classic Link","_sVersion":"2.0","_aFiles":[{"_idRow":9,"_sFile":"classic.zip","_nFilesize":100,"_sDownloadUrl":"https://gamebanana.com/dl/9","_tsDateAdded":5}]}"#);
    p.reply("https://gamebanana.com/dl/9", &zip(&[("Classic/link.o2r", b"O2R")]));
    let out = dr.s.open(&mut ui, Page::Mods("shipwright".into()));
    for d in out { dr.act(&mut ui, &mut p, d); }
    run(&mut dr, &mut ui, &mut p);
    assert_eq!(dr.s.mod_lists["shipwright~list-gamebanana"].len(), 1);
    // The list's Graft button grafts it.
    let graft = dr.s.buttons(&ui).into_iter().find(|(_, l)| l == "Graft").expect("a Graft button").0;
    ui.layout();
    let c = ui.rect(graft).center();
    let mut rs = Vec::new();
    for kind in [weft::input::PointerKind::Move, weft::input::PointerKind::Down(weft::input::Button::Left), weft::input::PointerKind::Up(weft::input::Button::Left)] {
        rs.extend(ui.handle(weft::input::Event::Pointer(weft::input::Pointer { x: c.x, y: c.y, kind })));
    }
    for r in rs { dr.on(&mut ui, &mut p, &r); }
    run(&mut dr, &mut ui, &mut p);
    let m = dr.s.library.mods[0].clone();
    assert_eq!((m.key.as_str(), m.title.as_str(), m.version.as_str(), m.files.clone()), ("gamebanana-4242", "Classic Link", "2.0", vec!["link.o2r".to_string()]));
    assert!(p.disk.size("/data/sexport/games/shipwright/mods/link.o2r").is_some());
    // Nexus Mods: every API request goes out asking the platform for the key.
    p.reply("https://api.nexusmods.com/v1/games/shipofharkinian/mods/12/files.json",
        br#"{"files":[{"file_id":77,"file_name":"pack-1.zip","category_name":"MAIN","size_in_bytes":3,"uploaded_timestamp":4,"version":"1.1"}]}"#);
    p.reply("https://api.nexusmods.com/v1/games/shipofharkinian/mods/12/files/77/download_link.json", br#"[{"URI":"https://cf-files.nexusmods.com/pack-1.zip?md5=x"}]"#);
    p.reply("https://cf-files.nexusmods.com/pack-1.zip?md5=x", &zip(&[("pack.otr", b"OTR")]));
    dr.act(&mut ui, &mut p, Do::AddMod { game: "shipwright".into(), link: "https://www.nexusmods.com/shipofharkinian/mods/12".into() });
    run(&mut dr, &mut ui, &mut p);
    assert!(p.asked.iter().any(|a| a == "https://api.nexusmods.com/v1/games/shipofharkinian/mods/12/files.json [apikey]"));
    assert!(p.asked.iter().any(|a| a == "https://cf-files.nexusmods.com/pack-1.zip?md5=x"), "the file itself goes without the key");
    let n = dr.s.library.mods.iter().find(|m| m.key == "nexus-shipofharkinian-12").expect("grafted").clone();
    assert_eq!((n.version.as_str(), n.files.clone()), ("1.1", vec!["pack.otr".to_string()]));
    // A free account's nxm:// link goes straight to the download address, key and expiry along.
    p.reply("https://api.nexusmods.com/v1/games/shipofharkinian/mods/13/files/5/download_link.json?key=k1&expires=99", br#"[{"URI":"https://cf-files.nexusmods.com/b.otr"}]"#);
    p.reply("https://cf-files.nexusmods.com/b.otr", b"OTR2");
    dr.act(&mut ui, &mut p, Do::AddMod { game: "shipwright".into(), link: "nxm://shipofharkinian/mods/13/files/5?key=k1&expires=99&user_id=1".into() });
    run(&mut dr, &mut ui, &mut p);
    assert!(p.disk.size("/data/sexport/games/shipwright/mods/b.otr").is_some());
}

/// Grafts game `b` from release `tag` (the same files each time).
fn graft_b(dr: &mut Driver, ui: &mut Ui, p: &mut Fake, url: &str, tag: &str) {
    let z = zip(&[("Game/game", b"\x7fELF-pretend"), ("Game/data/level.bin", b"level one"), ("Game/sexport.txt", b"program=game\n")]);
    let hash = sexport_ui::verify::hex(&sexport_ui::verify::sha256(&z));
    let file = format!("https://github.com/a/b/releases/download/{tag}/b-sexos-x86_64.zip");
    p.reply(url, format!(r#"{{"tag_name":"{tag}","assets":[{{"name":"b-sexos-x86_64.zip","size":{},"browser_download_url":"{file}","digest":"sha256:{hash}"}}]}}"#, z.len()).as_bytes());
    p.reply(&file, &z);
    run(dr, ui, p);
}

#[test]
fn verify_finds_a_changed_file_and_repair_grafts_the_same_version_again() {
    let mut ui = Ui::new(1280, 2400, Theme::dark(), Strings::new("en"));
    let mut p = Fake::new();
    let mut dr = Driver::start(&mut ui, &mut p);
    dr.act(&mut ui, &mut p, Do::Graft { id: "b".into(), title: "B".into(), repo: "a/b".into() });
    graft_b(&mut dr, &mut ui, &mut p, "https://api.github.com/repos/a/b/releases/latest", "v1");
    assert!(p.log.iter().any(|l| l == "[sexport.files] id=b files=3"), "{:?}", p.log);
    dr.act(&mut ui, &mut p, Do::Verify("b".into()));
    assert!(dr.s.verified["b"].as_ref().unwrap().ok());
    // A save written later is the person's: still fine.
    disk::mkdirs(&mut p.disk, "/data/sexport/games/b/saves").unwrap();
    disk::write_all(&mut p.disk, "/data/sexport/games/b/saves/slot", b"mine").unwrap();
    dr.act(&mut ui, &mut p, Do::Verify("b".into()));
    assert!(dr.s.verified["b"].as_ref().unwrap().ok());
    disk::write_all(&mut p.disk, "/data/sexport/games/b/data/level.bin", b"level 0ne").unwrap();
    dr.act(&mut ui, &mut p, Do::Verify("b".into()));
    let r = dr.s.verified["b"].clone().unwrap();
    assert_eq!(r.changed, ["data/level.bin"]);
    // Repair asks for the grafted version by its tag, not the newest.
    dr.act(&mut ui, &mut p, Do::Repair("b".into()));
    graft_b(&mut dr, &mut ui, &mut p, "https://api.github.com/repos/a/b/releases/tags/v1", "v1");
    assert_eq!(disk::read_all(&mut p.disk, "/data/sexport/games/b/data/level.bin", 100).unwrap(), b"level one");
    assert_eq!(disk::read_all(&mut p.disk, "/data/sexport/games/b/saves/slot", 100).unwrap(), b"mine");
    assert!(!dr.s.verified.contains_key("b"), "a new graft forgets the old verdict");
    dr.act(&mut ui, &mut p, Do::Verify("b".into()));
    assert!(dr.s.verified["b"].as_ref().unwrap().ok());
    // Storage measures it; Prune takes its file list too.
    dr.act(&mut ui, &mut p, Do::Storage);
    let rooms = dr.s.rooms.clone().unwrap();
    assert_eq!(rooms.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["b"]);
    assert!(rooms[0].files > 0 && rooms[0].backups > 0, "{rooms:?}");
    dr.act(&mut ui, &mut p, Do::Prune("b".into()));
    assert!(p.disk.size("/data/sexport/manifests/b.txt").is_none());
}

#[test]
fn check_all_for_updates_asks_for_every_game_and_mod() {
    let mut ui = Ui::new(1280, 2400, Theme::dark(), Strings::new("en"));
    let mut p = Fake::new();
    zelda_library(&mut p);
    let mut dr = Driver::start(&mut ui, &mut p);
    dr.act(&mut ui, &mut p, Do::UpdateAll);
    assert!(dr.s.queue.busy("zelda64recomp"));
    // System games have nothing to update.
    assert!(!dr.s.queue.busy("driftspark"));
    assert!(p.log.iter().any(|l| l.starts_with("[sexport.updateall] games=1 mods=0")), "{:?}", p.log);
}

#[test]
fn cloud_saves_go_up_sealed_on_their_own_and_come_back() {
    let mut ui = Ui::new(1280, 2400, Theme::dark(), Strings::new("en"));
    let mut p = Fake::new();
    zelda_library(&mut p);
    let mut dr = Driver::start(&mut ui, &mut p);
    let g = dr.s.library.get("zelda64recomp").unwrap().clone();
    disk::mkdirs(&mut p.disk, &g.saves_folder()).unwrap();
    disk::write_all(&mut p.disk, &disk::join(&g.saves_folder(), "slot1.sav"), b"triforce").unwrap();
    // Set up: the list is read at once (none there yet).
    let store = sexport_ui::cloud::Store::from_text("https://dav.test/me/saves").unwrap();
    dr.act(&mut ui, &mut p, Do::CloudSetup(Some(store)));
    run(&mut dr, &mut ui, &mut p);
    assert_eq!(dr.s.cloud_list.as_deref(), Some(&[][..]));
    assert!(p.asked.iter().any(|a| a == "https://dav.test/me/saves/sexport-saves.txt [authorization]"), "{:?}", p.asked);
    dr.act(&mut ui, &mut p, Do::CloudAuto(true));
    assert!(String::from_utf8(disk::read_all(&mut p.disk, sexport_ui::cloud::SETTINGS, 4096).unwrap()).unwrap().contains("auto=on"));
    // A backup goes up on its own, sealed.
    dr.act(&mut ui, &mut p, Do::Backup("zelda64recomp".into()));
    run(&mut dr, &mut ui, &mut p);
    let name = sexport_ui::saves::name_for("zelda64recomp", p.civil_ms());
    let local = disk::read_all(&mut p.disk, &disk::join(&g.backups_folder(), &name), 1 << 20).unwrap();
    let up = p.dav.get(&format!("https://dav.test/me/saves/sexport-zelda64recomp-{name}.sealed")).expect("uploaded").clone();
    assert!(up.starts_with(b"SEALED:") && up[7..] == local[..], "only the sealed copy leaves the device");
    assert_eq!(dr.s.cloud_list.as_ref().unwrap().len(), 1);
    assert!(p.disk.list(sexport_ui::cloud::SEALED).unwrap_or_default().iter().all(|i| p.disk.list(&disk::join(sexport_ui::cloud::SEALED, &i.name)).unwrap_or_default().is_empty()), "no sealed copies left behind");
    // On another device (here: the backup pruned), it comes back among the backups.
    disk::remove_tree(&mut p.disk, &g.backups_folder()).unwrap();
    dr.act(&mut ui, &mut p, Do::CloudDownload { id: "zelda64recomp".into(), name: name.clone() });
    run(&mut dr, &mut ui, &mut p);
    assert_eq!(disk::read_all(&mut p.disk, &disk::join(&g.backups_folder(), &name), 1 << 20).unwrap(), local);
    assert!(p.log.iter().any(|l| l.starts_with("[sexport.cloud] op=download ok=1")), "{:?}", p.log);
    // A file changed in the cloud is refused before it is opened.
    disk::remove_tree(&mut p.disk, &g.backups_folder()).unwrap();
    p.dav.insert(format!("https://dav.test/me/saves/sexport-zelda64recomp-{name}.sealed"), b"SEALED:evil".to_vec());
    dr.act(&mut ui, &mut p, Do::CloudDownload { id: "zelda64recomp".into(), name: name.clone() });
    run(&mut dr, &mut ui, &mut p);
    assert!(p.disk.size(&disk::join(&g.backups_folder(), &name)).is_none());
    assert!(dr.s.cloud_words.contains("SHA-256"), "{}", dr.s.cloud_words);
}

#[test]
fn games_from_another_device_graft_with_their_mods_and_settings() {
    let mut ui = Ui::new(1280, 2400, Theme::dark(), Strings::new("en"));
    let mut p = Fake::new();
    // The record another device left (through Passport): game b with a GitHub mod, and cloud saves.
    disk::mkdirs(&mut p.disk, library::ROOT).unwrap();
    let record = "# Sexport sync 1\ncloud.store=github:me/saves@main/sexport\ncloud.auto=on\n\n[game]\nid=b\ntitle=B\nrepo=a/b\nversion=v1\nfavourite=1\ncollections=Shooters\n\n[mod]\ngame=b\nkey=m-cool\ntitle=cool\nversion=v2\nsource=github:m/cool\nfiles=cool.nrm\nenabled=1\n";
    disk::write_all(&mut p.disk, sexport_ui::sync::SYNC, record.as_bytes()).unwrap();
    let mut dr = Driver::start(&mut ui, &mut p);
    assert_eq!(dr.s.elsewhere.games.len(), 1);
    assert_eq!(dr.s.elsewhere.mods.len(), 1, "{:?}", dr.s.elsewhere.mods);
    assert!(dr.s.cloud.store.is_some() && dr.s.cloud.auto, "cloud saves set up as on the other device");
    let pack = zip(&[("cool.pak", b"PAK")]);
    let hash = sexport_ui::verify::hex(&sexport_ui::verify::sha256(&pack));
    p.reply("https://api.github.com/repos/m/cool/releases/latest", format!(r#"{{"tag_name":"v2","assets":[
        {{"name":"cool.zip","size":{},"browser_download_url":"https://github.com/m/cool/releases/download/v2/cool.zip","digest":"sha256:{hash}"}}]}}"#, pack.len()).as_bytes());
    p.reply("https://github.com/m/cool/releases/download/v2/cool.zip", &pack);
    dr.act(&mut ui, &mut p, Do::GraftElsewhere("b".into()));
    graft_b(&mut dr, &mut ui, &mut p, "https://api.github.com/repos/a/b/releases/latest", "v1");
    let b = dr.s.library.get("b").expect("grafted").clone();
    assert!(b.favourite);
    assert_eq!(b.prefs.collections, ["Shooters"]);
    assert_eq!(dr.s.library.mods.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(), ["m-cool"], "{:?}", dr.s.queue.jobs.iter().map(|j| (j.id.clone(), j.words())).collect::<Vec<_>>());
    assert!(dr.s.elsewhere.games.is_empty());
    // The record now holds b as this device's own, with its mod.
    let text = String::from_utf8(disk::read_all(&mut p.disk, sexport_ui::sync::SYNC, 1 << 20).unwrap()).unwrap();
    let (lib, cloud) = sexport_ui::sync::parse(&text);
    assert_eq!((lib.games.len(), lib.mods.len(), cloud.auto), (1, 1, true));
    // Forget drops a game offered from elsewhere.
    disk::write_all(&mut p.disk, sexport_ui::sync::SYNC, b"[game]\nid=c\ntitle=C\nrepo=a/c\n").unwrap();
    let mut dr = Driver::start(&mut ui, &mut p);
    assert_eq!(dr.s.elsewhere.games.len(), 1);
    dr.act(&mut ui, &mut p, Do::Forget("c".into()));
    let text = String::from_utf8(disk::read_all(&mut p.disk, sexport_ui::sync::SYNC, 1 << 20).unwrap()).unwrap();
    assert!(!text.contains("id=c"));
    assert!(text.contains("id=b"));
}

#[test]
fn steam_and_epic_libraries_show_beside_sexports_own() {
    let mut ui = Ui::new(1280, 2400, Theme::dark(), Strings::new("en"));
    let mut p = Fake::new();
    let mut dr = Driver::start(&mut ui, &mut p);
    p.reply("https://api.steampowered.com/ISteamUser/ResolveVanityURL/v1/?vanityurl=me", br#"{"response":{"steamid":"76561197960287930","success":1}}"#);
    p.reply("https://api.steampowered.com/IPlayerService/GetOwnedGames/v1/?steamid=76561197960287930&include_appinfo=1&include_played_free_games=1&format=json",
        br#"{"response":{"game_count":1,"games":[{"appid":620,"name":"Portal 2","playtime_forever":754}]}}"#);
    dr.act(&mut ui, &mut p, Do::SteamConnect(sexport_ui::stores::SteamAccount::Vanity("me".into())));
    run(&mut dr, &mut ui, &mut p);
    assert!(p.asked.iter().any(|a| a.ends_with("vanityurl=me [key]")), "the key goes from the keychain: {:?}", p.asked);
    assert_eq!(dr.s.steam_id, Some(76561197960287930));
    assert_eq!(dr.s.owned.len(), 1);
    p.pick = Some(br#"[{"app_name":"Sugar","app_title":"Celeste","metadata":{}}]"#.to_vec());
    dr.act(&mut ui, &mut p, Do::EpicImport);
    assert_eq!(dr.s.owned.iter().map(|o| o.title.as_str()).collect::<Vec<_>>(), ["Celeste", "Portal 2"]);
    // Both come back at the next start, with the account.
    let dr = Driver::start(&mut ui, &mut p);
    assert_eq!((dr.s.owned.len(), dr.s.steam_id), (2, Some(76561197960287930)));
    assert!(p.disk.size("/data/sexport/epic-import.json").is_none());
}

#[test]
fn big_picture_plays_with_a_controller_and_goes_full_screen() {
    use sexport_ui::app::Pad;
    let mut ui = Ui::new(1280, 800, Theme::dark(), Strings::new("en"));
    let mut p = Fake::new();
    let mut dr = Driver::start(&mut ui, &mut p);
    dr.act(&mut ui, &mut p, Do::Graft { id: "b".into(), title: "B".into(), repo: "a/b".into() });
    graft_b(&mut dr, &mut ui, &mut p, "https://api.github.com/repos/a/b/releases/latest", "v1");
    // Start opens Big Picture, full screen.
    dr.pad(&mut ui, &mut p, Pad::Start);
    assert!(dr.s.big.is_some());
    assert!(p.log.iter().any(|l| l == "fullscreen true"));
    // The game that plays here comes first; A then A plays it.
    let first = dr.s.buttons(&ui).into_iter().map(|(_, l)| l).collect::<Vec<_>>();
    assert_eq!(first.first().map(String::as_str), Some("Play"), "{first:?}");
    dr.pad(&mut ui, &mut p, Pad::A);
    assert_eq!(dr.s.big.as_ref().unwrap().action, Some(0));
    dr.pad(&mut ui, &mut p, Pad::A);
    assert!(p.log.iter().any(|l| l == "launch /data/sexport/games/b/game"), "{:?}", p.log);
    // B backs out of the actions, B again leaves Big Picture.
    dr.pad(&mut ui, &mut p, Pad::B);
    assert_eq!(dr.s.big.as_ref().unwrap().action, None);
    dr.pad(&mut ui, &mut p, Pad::Right);
    assert_eq!(dr.s.big.as_ref().unwrap().game, 1);
    dr.pad(&mut ui, &mut p, Pad::B);
    assert!(dr.s.big.is_none());
    assert!(p.log.iter().any(|l| l == "fullscreen false"));
    // The keyboard stands in for a controller: Shift+F11 command, then Escape's command.
    dr.on(&mut ui, &mut p, &weft::Response::Command("sexport.bigpicture".into()));
    assert!(dr.s.big.is_some());
    dr.on(&mut ui, &mut p, &weft::Response::Command("sexport.big.start".into()));
    assert!(dr.s.big.is_none());
}
