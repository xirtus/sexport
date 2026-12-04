// SPDX-License-Identifier: GPL-3.0-only
//! What Sexport does between the window and the system, the same on every platform:
//! moving downloads along, unpacking, grafting mods, backups, play time. A platform
//! (SexOS's `apps/sexport`, later the desktop programs) implements [`Platform`] —
//! files, the network, starting a game, the system's Open and Save boxes — and runs
//! its event loop around [`Driver`].
use alloc::collections::{BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use weft::Ui;

use crate::app::{Do, Page, Sexport};
use crate::disk::{self, Disk};
use crate::job::{self, Job, Step, Target, Want};
use crate::library::{self, Game, Runs};
use crate::release::Build;
use crate::{cloud, files, mods, net, saves, stores, sync, unpack, verify};

/// One piece of news from a network exchange.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetEvent {
    /// Nothing new yet.
    Pending,
    /// The reply's status line and headers. `location` only on a redirect.
    Head { status: u16, location: Option<String>, length: Option<u64> },
    /// The next bytes of the body.
    Bytes(Vec<u8>),
    /// The body is complete.
    End,
    Failed(String),
}

/// What became of a game that was started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GameEvent { Started, Refused(String), Ended }

/// What Sexport needs from the system it runs on.
pub trait Platform {
    /// Sexport's own folder, at [`library::ROOT`].
    fn disk(&mut self) -> &mut dyn Disk;
    /// Milliseconds since some fixed moment, for play time and speed.
    fn ticks_ms(&self) -> u64;
    /// Milliseconds since 1970 (UTC), for dates; 0 when unknown.
    fn civil_ms(&self) -> u64;
    /// A line for the system log (gates read these).
    fn log(&mut self, line: &str);
    /// Starts an exchange ([`net::Request`]: GET or PUT, at most `max` reply body
    /// bytes, `api` for GitHub's JSON headers). One exchange at a time. `secret`: a
    /// header whose value the platform fills in from the system keychain (Leeloo
    /// Multipass on SexOS); Sexport never sees it. Without that keychain, refuse with
    /// words that say so.
    fn net_start(&mut self, r: &net::Request) -> Result<(), String>;
    fn net_poll(&mut self) -> NetEvent;
    fn net_cancel(&mut self);
    /// True when the exchange has had nothing for a while: let the window have a turn.
    fn net_quiet(&self) -> bool;
    /// Starts `g` (whose program is at `path`, or a system program by name).
    fn launch(&mut self, g: &Game, path: &str) -> Result<(), String>;
    fn game_event(&mut self) -> Option<GameEvent>;
    /// The system's Open box: copies the picked file to `to` (at most `max` bytes).
    /// Ok(false) when the person cancelled.
    fn import(&mut self, to: &str, max: u64) -> Result<bool, String>;
    /// The system's Save box: copies `from` where the person picks, offering `name`.
    fn export(&mut self, from: &str, name: &str) -> Result<bool, String>;
    /// Shows a folder in the file manager; false if it couldn't.
    fn show_folder(&mut self, path: &str) -> bool;
    /// Decodes a picture: (width, height, 0xAARRGGBB pixels).
    fn decode_image(&mut self, bytes: &[u8]) -> Option<(usize, usize, Vec<u32>)>;
    /// Seals file `from` into `to` with a key the system keychain keeps for Sexport
    /// (never shown to it), for cloud saves. Refuse when there is no keychain.
    fn seal(&mut self, from: &str, to: &str) -> Result<(), String>;
    /// Big Picture turned on or off: the window goes full screen (or back).
    fn fullscreen(&mut self, on: bool);
    /// Opens what [`Platform::seal`] made (on this device or another of the person's).
    fn open(&mut self, from: &str, to: &str) -> Result<(), String>;
}

enum Net { Idle, Fetch { status: u16, body: Vec<u8> }, Download { part: String, head: bool }, Cloud { status: u16, body: Vec<u8>, max: usize } }

/// A cloud operation waiting its turn.
#[derive(Clone, Debug, PartialEq, Eq)]
enum CloudWant { Refresh, Upload { game: String, name: String }, Download { game: String, name: String }, Steam(stores::SteamAccount) }

/// An exchange that runs beside the downloads: cloud saves, the Steam library.
enum Side { Cloud(cloud::Task), Steam(stores::SteamFetch) }

impl Side {
    fn request(&self) -> Option<net::Request> { match self { Side::Cloud(t) => t.request(), Side::Steam(f) => f.request() } }
    fn reply(&mut self, status: u16, body: &[u8]) { match self { Side::Cloud(t) => t.reply(status, body), Side::Steam(f) => f.reply(status, body) } }
    fn is_finished(&self) -> bool { match self { Side::Cloud(t) => t.is_finished(), Side::Steam(f) => f.is_finished() } }
    fn fail(&mut self, why: String) { match self { Side::Cloud(t) => t.step = cloud::Step::Failed(why), Side::Steam(f) => f.fail(why) } }
}

struct Playing { id: String, since: u64, started: bool }

pub struct Driver {
    pub s: Sexport,
    net: Net,
    playing: Option<Playing>,
    last_words: String,
    last_tick: u64,
    cloud: Option<Side>,
    cloud_next: VecDeque<CloudWant>,
}

/// Where a job's download is kept while it comes in.
pub fn part_of(id: &str) -> String { disk::join(library::DOWNLOADS, &alloc::format!("{id}.part")) }

impl Driver {
    /// Reads the library, clears cut-off downloads and builds the window.
    pub fn start(ui: &mut Ui, p: &mut dyn Platform) -> Driver {
        let d = p.disk();
        let _ = disk::mkdirs(d, library::ROOT);
        for f in [library::GAMES, library::DOWNLOADS, library::BACKUPS, library::COVERS] { let _ = d.mkdir(f); }
        let text = disk::read_all(d, library::LIBRARY, 4 << 20).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let lib = crate::with_system_games(library::Library::parse(&text));
        // A download cut off by a reboot starts again from the beginning.
        if let Ok(items) = d.list(library::DOWNLOADS) { for i in items { let _ = disk::remove_tree(d, &disk::join(library::DOWNLOADS, &i.name)); } }
        let settings = disk::read_all(d, cloud::SETTINGS, 64 << 10).map(|b| cloud::Settings::parse(&String::from_utf8_lossy(&b))).unwrap_or_default();
        // A sealed copy cut off on its way is of no use.
        let _ = disk::remove_tree(d, cloud::SEALED);
        // Another device's record: its games this one lacks, and its cloud saves if none here.
        let synced = disk::read_all(d, sync::SYNC, sync::SYNC_MAX).map(|b| sync::parse(&String::from_utf8_lossy(&b))).ok();
        let mut settings = settings;
        let mut elsewhere = library::Library::default();
        if let Some((other, c)) = synced {
            elsewhere = sync::elsewhere(&lib, &other);
            if settings.store.is_none() && c.store.is_some() { settings = c; let _ = disk::write_all(d, cloud::SETTINGS, settings.to_text().as_bytes()); }
        }
        let mut s = Sexport::build(ui, lib);
        s.cloud = settings;
        s.elsewhere = elsewhere;
        s.owned = disk::read_all(d, stores::OWNED, stores::LIST_MAX as u64).map(|b| stores::parse(&String::from_utf8_lossy(&b))).unwrap_or_default();
        s.steam_id = disk::read_all(d, stores::STEAM_ID, 64).ok().and_then(|b| String::from_utf8_lossy(&b).trim().parse().ok());
        let mut dr = Driver { s, net: Net::Idle, playing: None, last_words: String::new(), last_tick: 0, cloud: None, cloud_next: VecDeque::new() };
        let ids: Vec<String> = dr.s.library.games.iter().map(|g| g.id.clone()).collect();
        for id in ids { dr.load_cover(ui, p, &id); }
        dr
    }

    /// Something is downloading or going to the cloud: the loop should come back soon.
    pub fn busy(&self) -> bool { self.s.queue.active().is_some() || self.cloud.is_some() || !self.cloud_next.is_empty() }
    pub fn playing(&self) -> bool { self.playing.is_some() }
    /// The active job waits to be unpacked: present the window ("Unpacking…") first,
    /// then call [`Driver::unpack`].
    pub fn wants_unpack(&self) -> bool { self.s.queue.active().is_some_and(|j| j.step == Step::Unpack) }

    pub fn save_library(&mut self, p: &mut dyn Platform) {
        let text = self.s.library.to_text();
        if let Err(e) = disk::write_all(p.disk(), library::LIBRARY, text.as_bytes()) { p.log(&alloc::format!("[sexport.save.failed] {e}")); }
        self.save_sync(p);
    }

    /// The record the platform syncs between the person's devices.
    fn save_sync(&mut self, p: &mut dyn Platform) {
        let text = sync::to_text(&self.s.library, &self.s.elsewhere, &self.s.cloud);
        if disk::read_all(p.disk(), sync::SYNC, sync::SYNC_MAX).is_ok_and(|b| b == text.as_bytes()) { return; }
        match disk::write_all(p.disk(), sync::SYNC, text.as_bytes()) {
            Ok(()) => p.log(&alloc::format!("[sexport.sync] games={} elsewhere={}", self.s.library.games.iter().filter(|g| !g.is_system()).count(), self.s.elsewhere.games.len())),
            Err(e) => p.log(&alloc::format!("[sexport.sync.failed] {e}")),
        }
    }

    /// One turn of the loop: the downloads move on (a few network steps at most, so the
    /// window stays quick) and the running game's news comes in.
    pub fn tick(&mut self, ui: &mut Ui, p: &mut dyn Platform) {
        let jobs = self.s.queue.active().is_some();
        // A cloud exchange under way finishes first; otherwise the cloud waits for the downloads.
        if matches!(self.net, Net::Cloud { .. }) || (!jobs && (self.cloud.is_some() || !self.cloud_next.is_empty())) {
            self.cloud_pump(ui, p);
        } else if jobs && !self.wants_unpack() {
            let stepped = self.pump(p);
            self.after_step(ui, p, stepped);
        }
        self.watch_game(ui, p);
    }

    fn after_step(&mut self, ui: &mut Ui, p: &mut dyn Platform, stepped: bool) {
        self.collect_lists(ui);
        let finished = self.s.queue.active().is_none();
        let now = p.ticks_ms();
        let words = self.s.queue.jobs.first().map(|j| j.words()).unwrap_or_default();
        // A new step rebuilds the page; bytes only move the bars, a few times a second.
        if stepped && (finished || self.last_words.split(' ').next() != words.split(' ').next()) {
            self.s.jobs_changed(ui, true);
            if finished {
                if let Some(j) = self.s.queue.jobs.first() { let msg = alloc::format!("{}: {}", j.title, j.words()); self.s.say(ui, &msg); }
            }
        } else if now.saturating_sub(self.last_tick) >= 250 {
            self.last_tick = now;
            self.s.jobs_changed(ui, false);
        }
        self.last_words = words;
    }

    /// Finished mod lists move to the window; their jobs leave the queue.
    fn collect_lists(&mut self, ui: &mut Ui) {
        let mut got = false;
        for j in self.s.queue.jobs.iter_mut() {
            if let (Target::ModList { game, site }, Step::Done, Some(list)) = (&j.target, &j.step, j.packages.take()) { self.s.mod_lists.insert(job::list_job_id(game, site), list); got = true; }
        }
        if got {
            self.s.queue.jobs.retain(|j| !(matches!(j.target, Target::ModList { .. }) && j.step == Step::Done));
            if matches!(self.s.page, Page::Mods(_)) { self.s.refresh(ui); }
        }
    }

    fn job(&mut self) -> Option<&mut Job> { self.s.queue.active_mut() }

    fn pump(&mut self, p: &mut dyn Platform) -> bool {
        let before = self.job_state();
        let budget = p.ticks_ms() + 8;
        loop {
            match core::mem::replace(&mut self.net, Net::Idle) {
                Net::Idle => {
                    let Some(want) = self.job().map(|j| j.want()) else { break };
                    match want {
                        Want::Fetch(url) => {
                            let max = self.job().map_or(job::API_MAX, |j| j.fetch_max());
                            let secret = self.job().and_then(|j| j.secret());
                            match p.net_start(&net::Request::get(&url, true, max).with(secret)) { Ok(()) => self.net = Net::Fetch { status: 0, body: Vec::new() }, Err(e) => { self.fail(p, e); break; } }
                        }
                        Want::Download { url, max } => {
                            let part = part_of(&self.job().map(|j| j.id.clone()).unwrap_or_default());
                            let made = disk::mkdirs(p.disk(), library::DOWNLOADS).and_then(|_| p.disk().create(&part));
                            if let Err(e) = made { self.fail(p, e); break; }
                            match p.net_start(&net::Request::get(&url, false, max as usize + 4096)) { Ok(()) => self.net = Net::Download { part, head: false }, Err(e) => { self.fail(p, e); break; } }
                        }
                        Want::Unpack | Want::Nothing => break,
                    }
                }
                Net::Fetch { mut status, mut body } => match p.net_poll() {
                    NetEvent::Pending => { self.net = Net::Fetch { status, body }; if p.net_quiet() { break; } }
                    NetEvent::Head { location: Some(l), .. } => { p.net_cancel(); if let Some(j) = self.job() { j.redirect(&l); } }
                    NetEvent::Head { status: s, .. } => { status = s; self.net = Net::Fetch { status, body }; }
                    NetEvent::Bytes(b) => {
                        let max = self.job().map_or(job::API_MAX, |j| j.fetch_max());
                        if body.len() + b.len() > max { p.net_cancel(); self.fail(p, "The reply was larger than expected".into()); }
                        else { body.extend_from_slice(&b); self.net = Net::Fetch { status, body }; }
                    }
                    NetEvent::End => { if let Some(j) = self.job() { j.fetched(status, &body); } }
                    NetEvent::Failed(e) => self.fail(p, e),
                },
                Net::Cloud { .. } => break,
                Net::Download { part, head } => match p.net_poll() {
                    NetEvent::Pending => { self.net = Net::Download { part, head }; if p.net_quiet() { break; } }
                    NetEvent::Head { location: Some(l), .. } => { p.net_cancel(); if let Some(j) = self.job() { j.redirect(&l); } }
                    NetEvent::Head { status, length, .. } => {
                        if self.job().is_some_and(|j| j.head(status, length)) { self.net = Net::Download { part, head: true }; }
                        else { p.net_cancel(); let _ = p.disk().remove(&part); break; }
                    }
                    NetEvent::Bytes(b) if head => { if self.write_piece(p, &part, &b) { self.net = Net::Download { part, head }; } else { p.net_cancel(); break; } }
                    NetEvent::Bytes(_) => { p.net_cancel(); self.fail(p, "The download sent its file before its head".into()); let _ = p.disk().remove(&part); }
                    NetEvent::End => {
                        if let Some(j) = self.job() { j.downloaded(); }
                        if matches!(self.job().map(|j| j.step.clone()), None | Some(Step::Failed(_))) { let _ = p.disk().remove(&part); }
                    }
                    NetEvent::Failed(e) => { self.fail(p, e); let _ = p.disk().remove(&part); break; }
                },
            }
            if p.ticks_ms() >= budget { break; }
        }
        let after = self.job_state();
        if let (Some(j), true) = (self.s.queue.active().or(self.s.queue.jobs.first()), after != before) {
            p.log(&alloc::format!("[sexport.graft] id={} step={:?} words={}", j.id, j.step, j.words()));
        }
        after != before
    }

    /// The active job's step and words, to see whether anything changed.
    fn job_state(&self) -> (Option<String>, String) {
        match self.s.queue.active().or(self.s.queue.jobs.first()) {
            Some(j) => (Some(alloc::format!("{}:{:?}", j.id, j.step)), j.words()),
            None => (None, String::new()),
        }
    }

    fn write_piece(&mut self, p: &mut dyn Platform, part: &str, bytes: &[u8]) -> bool {
        if bytes.is_empty() { return true; }
        let Some(at) = self.job().map(|j| j.got) else { return false };
        if let Err(e) = p.disk().write_at(part, at, bytes) { self.fail(p, e); let _ = p.disk().remove(part); return false; }
        if let Some(j) = self.job() { j.bytes(bytes); }
        true
    }

    fn fail(&mut self, p: &mut dyn Platform, why: String) {
        if let Some(j) = self.job() { j.fail(why); }
        if !matches!(core::mem::replace(&mut self.net, Net::Idle), Net::Idle) { p.net_cancel(); }
    }

    /// The download checked out: unpack it into the game's folder (or put a mod's
    /// files in its mods folder) and add it to the library.
    pub fn unpack(&mut self, ui: &mut Ui, p: &mut dyn Platform) {
        let Some(j) = self.job().cloned() else { return };
        if j.step != Step::Unpack { return; }
        match &j.target {
            Target::Mod { game, key, source } => self.graft_mod(p, &j, game, key, source),
            Target::Game => self.unpack_game(ui, p, &j),
            Target::ModList { .. } => {}
        }
        self.after_step(ui, p, true);
    }

    fn unpack_game(&mut self, ui: &mut Ui, p: &mut dyn Platform, j: &Job) {
        let Some((i, choice)) = j.asset else { return };
        let name = j.release.as_ref().map(|r| r.assets[i].name.clone()).unwrap_or_default();
        let part = part_of(&j.id);
        let dest = disk::join(library::GAMES, &j.id);
        // An update: back the saves up first; the new files go over the old ones.
        if let Some(old) = self.s.library.get(&j.id).cloned() {
            if let Err(e) = self.backup(ui, p, &old, false) {
                let _ = p.disk().remove(&part);
                if let Some(j) = self.job() { j.fail(alloc::format!("The saves couldn't be backed up, so the update stopped: {e}")); }
                return;
            }
        }
        let res = if choice.packing.is_archive() { unpack::unpack(p.disk(), &part, &name, &dest, &mut |_, _| true) } else { unpack::place(p.disk(), &part, &name, &dest) };
        let _ = p.disk().remove(&part);
        let u = match res { Ok(u) => u, Err(e) => { if let Some(j) = self.job() { j.unpacked(Err(e)); } return; } };
        let Some(program) = u.program.clone() else {
            if let Some(j) = self.job() { j.unpacked(Err("The release has no program in it".into())); }
            return;
        };
        let port = crate::catalog::find(&j.id);
        let g = Game {
            id: j.id.clone(), title: u.title.clone().filter(|_| port.is_none()).unwrap_or(j.title.clone()), repo: j.repo.clone(),
            system: port.map_or(String::new(), |p| p.system.into()), version: j.version().into(), asset: name,
            runs: if choice.build == Build::SexOs { Runs::Here } else { Runs::Crossdress }, program, saves: u.saves.clone().unwrap_or("saves".into()),
            sha256: j.sha256.map(|h| verify::hex(&h)).unwrap_or_default(), checked: j.checked, size: u.bytes, added_ms: p.civil_ms(), played_ms: 0, last_played_ms: 0, favourite: false, prefs: Default::default(),
        };
        let _ = disk::mkdirs(p.disk(), &g.saves_folder());
        // The list Verify checks against later.
        match files::record(p.disk(), &g) {
            Ok(n) => p.log(&alloc::format!("[sexport.files] id={} files={n}", g.id)),
            Err(e) => p.log(&alloc::format!("[sexport.files.failed] id={} {e}", g.id)),
        }
        self.s.verified.remove(&g.id);
        let mut g = g;
        // A game from another device keeps the settings it had there.
        if let Some(e) = self.s.elsewhere.get(&g.id).cloned() {
            g.prefs = e.prefs; g.favourite = e.favourite;
            self.s.elsewhere.games.retain(|o| o.id != g.id);
            self.s.elsewhere.mods.retain(|m| m.game != g.id);
        }
        self.s.library.put(g);
        self.save_library(p);
        if let Some(j) = self.job() { j.unpacked(Ok(())); }
    }

    fn graft_mod(&mut self, p: &mut dyn Platform, j: &Job, game: &str, key: &str, source: &mods::Source) {
        let part = part_of(&j.id);
        let Some(g) = self.s.library.get(game).cloned() else {
            let _ = p.disk().remove(&part);
            if let Some(j) = self.job() { j.unpacked(Err("The game isn't in the library any more".into())); }
            return;
        };
        let home = mods::home(game);
        // The file's name says how it is packed: a release asset's, or the address's last part.
        let name = match (&j.release, j.asset) {
            (Some(r), Some((i, _))) => r.assets[i].name.clone(),
            _ if !j.file_name.is_empty() => j.file_name.clone(),
            _ => match source {
                mods::Source::Thunderstore { package, .. } => alloc::format!("{package}.zip"),
                _ => j.url_name(),
            },
        };
        // Another mod with the same name from elsewhere keeps its own key and files.
        let key = &mods::free_key(&self.s.library.mods, game, key, source);
        let old = self.s.library.mods_of(game).find(|m| &m.key == key).cloned();
        let others = mods::owned(&self.s.library.mods, game, key);
        let res = mods::install(p.disk(), &part, &name, &g, &home, key, &others, old.as_ref());
        let _ = p.disk().remove(&part);
        match res {
            Ok(got) => {
                let ts_list = match source { mods::Source::Thunderstore { community, .. } => self.s.mod_lists.get(&job::list_job_id(game, &mods::Site::Thunderstore(community.clone()))), _ => None };
                let needs = match (source, ts_list) {
                    (mods::Source::Thunderstore { package, .. }, Some(list)) => list.iter().find(|p| &p.full_name == package).map(|p| p.deps.clone()).unwrap_or_default(),
                    _ => old.as_ref().map(|m| m.needs.clone()).unwrap_or_default(),
                };
                let title = match source {
                    mods::Source::Thunderstore { .. } | mods::Source::GameBanana(_) => j.title.clone(),
                    _ => old.as_ref().map(|m| m.title.clone()).unwrap_or(j.title.clone()),
                };
                let m = mods::Mod {
                    game: game.into(), key: key.into(), title, version: j.version().into(), source: source.clone(), files: got.files, enabled: true,
                    sha256: j.sha256.map(|h| verify::hex(&h)).unwrap_or_default(), checked: j.checked, size: got.bytes, added_ms: p.civil_ms(), needs,
                };
                let mut m = m;
                // An update of a switched-off mod stays off.
                if old.as_ref().is_some_and(|o| !o.enabled) {
                    if let Err(e) = mods::set_enabled(p.disk(), &mut m, &home, &g, false) { p.log(&alloc::format!("[sexport.mod.off.failed] key={key} {e}")); }
                }
                p.log(&alloc::format!("[sexport.mod] game={game} key={key} files={}", m.files.len()));
                self.s.library.put_mod(m);
                self.save_library(p);
                if let Some(j) = self.job() { j.unpacked(Ok(())); }
            }
            Err(e) => { if let Some(j) = self.job() { j.unpacked(Err(e)); } }
        }
    }

    /// Backs the game's saves up. Callers about to delete or replace them stop
    /// unless this is Ok: the saves are never removed without a backup.
    fn backup(&mut self, ui: &mut Ui, p: &mut dyn Platform, g: &Game, say: bool) -> Result<(), String> {
        let now = p.civil_ms();
        let zip = disk::join(&g.backups_folder(), &saves::name_for(&g.id, now));
        let r = saves::backup(p.disk(), &g.saves_folder(), &zip, (now / 1000) as i64);
        match &r {
            Ok(0) => if say { self.s.say(ui, "No saves to back up yet") },
            Ok(n) => {
                p.log(&alloc::format!("[sexport.backup] id={} files={}", g.id, n));
                if say { self.s.say(ui, &alloc::format!("Backed up {n} save files")); }
                if self.s.cloud.auto && self.s.cloud.store.is_some() { self.cloud_next.push_back(CloudWant::Upload { game: g.id.clone(), name: saves::name_for(&g.id, now) }); }
            }
            Err(e) => { p.log(&alloc::format!("[sexport.backup.failed] id={}", g.id)); self.s.say(ui, &alloc::format!("Backup failed: {e}")); }
        }
        self.list_backups(ui, p, &g.id);
        r.map(|_| ())
    }

    fn list_backups(&mut self, ui: &mut Ui, p: &mut dyn Platform, id: &str) {
        let Some(g) = self.s.library.get(id).cloned() else { return };
        let list = saves::list(p.disk(), &g.backups_folder());
        self.s.set_backups(ui, list);
    }

    fn play(&mut self, ui: &mut Ui, p: &mut dyn Platform, id: &str) {
        let Some(g) = self.s.library.get(id).cloned() else { return };
        if g.runs != Runs::Here { return; }
        let path = if g.is_system() { g.program.clone() } else { disk::join(&g.folder(), &g.program) };
        let r = p.launch(&g, &path);
        p.log(&alloc::format!("[sexport.play] id={} ok={}", id, r.is_ok() as u8));
        match r {
            Ok(()) => { self.playing = Some(Playing { id: id.into(), since: p.ticks_ms(), started: false }); self.s.say(ui, &alloc::format!("Starting {}…", g.title)); }
            Err(e) => self.s.say(ui, &alloc::format!("{} didn't start ({e})", g.title)),
        }
    }

    /// The running game's news: started, refused, ended (play time).
    fn watch_game(&mut self, ui: &mut Ui, p: &mut dyn Platform) {
        if self.playing.is_none() { return; }
        let Some(e) = p.game_event() else { return };
        let Some(pl) = self.playing.as_mut() else { return };
        match e {
            GameEvent::Started => { pl.started = true; pl.since = p.ticks_ms(); }
            GameEvent::Refused(why) => {
                let id = pl.id.clone();
                self.playing = None;
                self.s.say(ui, &alloc::format!("{id} didn't start (refused, {why})"));
            }
            GameEvent::Ended => {
                let (id, ms) = (pl.id.clone(), p.ticks_ms().saturating_sub(pl.since));
                self.playing = None;
                p.log(&alloc::format!("[sexport.played] id={id} ms={ms}"));
                let now = p.civil_ms();
                if let Some(g) = self.s.library.get_mut(&id) { g.played_ms += ms; g.last_played_ms = now; }
                self.save_library(p);
                self.s.refresh(ui);
            }
        }
    }

    pub fn load_cover(&mut self, ui: &mut Ui, p: &mut dyn Platform, id: &str) {
        let path = disk::join(library::COVERS, id);
        let Ok(bytes) = disk::read_all(p.disk(), &path, 16 << 20) else { return };
        if let Some((w, h, px)) = p.decode_image(&bytes) { self.s.set_cover(ui, id, w, h, &px); }
    }

    /// Cancels the exchange in flight (the program is closing).
    pub fn close(&mut self, p: &mut dyn Platform) {
        if !matches!(core::mem::replace(&mut self.net, Net::Idle), Net::Idle) { p.net_cancel(); }
        p.log("[sexport.closed]");
    }

    /// Hands a window response to Sexport and carries out what it asks. Returns true
    /// when the person asked to quit.
    pub fn on(&mut self, ui: &mut Ui, p: &mut dyn Platform, r: &weft::Response) -> bool {
        let was = self.s.big.is_some();
        let mut quit = false;
        for d in self.s.on(ui, r) { quit |= self.act(ui, p, d); }
        self.big_changed(p, was);
        quit
    }

    /// A controller button (Big Picture): the platform sends these while Sexport has
    /// the focus. Start opens Big Picture when it isn't showing.
    pub fn pad(&mut self, ui: &mut Ui, p: &mut dyn Platform, b: crate::app::Pad) -> bool {
        let was = self.s.big.is_some();
        if !was {
            if b == crate::app::Pad::Start { self.s.set_big(ui, true); }
            self.big_changed(p, was);
            return false;
        }
        let mut quit = false;
        for d in self.s.pad(ui, b) { quit |= self.act(ui, p, d); }
        self.big_changed(p, was);
        quit
    }

    fn big_changed(&mut self, p: &mut dyn Platform, was: bool) {
        let now = self.s.big.is_some();
        if now != was { p.log(&alloc::format!("[sexport.bigpicture] on={}", now as u8)); p.fullscreen(now); }
    }

    /// Carries out one [`Do`]; true for [`Do::Quit`].
    pub fn act(&mut self, ui: &mut Ui, p: &mut dyn Platform, d: Do) -> bool {
        match d {
            Do::Play(id) => self.play(ui, p, &id),
            Do::Graft { id, title, repo } => {
                if self.s.queue.busy(&id) { return false; }
                self.s.queue.add(Job::new(&id, &title, &repo, p.ticks_ms()));
                self.s.say(ui, &alloc::format!("Grafting {title}…"));
                self.s.jobs_changed(ui, true);
            }
            Do::SteamConnect(a) => { self.cloud_next.retain(|w| !matches!(w, CloudWant::Steam(_))); self.cloud_next.push_back(CloudWant::Steam(a)); }
            Do::SteamRefresh => if let Some(id) = self.s.steam_id { self.cloud_next.push_back(CloudWant::Steam(stores::SteamAccount::Id(id))); },
            Do::EpicImport => {
                let to = disk::join(library::ROOT, "epic-import.json");
                match p.import(&to, stores::LIST_MAX as u64) {
                    Ok(false) => {}
                    Ok(true) => {
                        let got = disk::read_all(p.disk(), &to, stores::LIST_MAX as u64).map_err(String::from).and_then(|b| stores::parse_epic(&String::from_utf8_lossy(&b)));
                        let _ = p.disk().remove(&to);
                        match got {
                            Ok(list) => {
                                let n = list.len();
                                let mut all = self.s.owned.clone();
                                stores::replace(&mut all, stores::Shop::Epic, list);
                                self.save_owned(p, &all);
                                p.log(&alloc::format!("[sexport.epic] games={n}"));
                                self.s.set_owned(ui, Some(all), &alloc::format!("{n} games on Epic"));
                            }
                            Err(e) => { self.s.set_owned(ui, None, &e); self.s.say(ui, &e); }
                        }
                    }
                    Err(e) => self.s.say(ui, &alloc::format!("Nothing was imported ({e})")),
                }
            }
            Do::GraftElsewhere(id) => {
                let Some(g) = self.s.elsewhere.get(&id).cloned() else { return false };
                if self.s.queue.busy(&id) { return false; }
                let now = p.ticks_ms();
                self.s.queue.add(Job::new(&g.id, &g.title, &g.repo, now));
                let mods: Vec<mods::Mod> = self.s.elsewhere.mods_of(&id).cloned().collect();
                for m in &mods { let mut j = Job::mod_source(&id, &m.source, now); self.rekey_mod(&mut j); self.s.queue.add(j); }
                p.log(&alloc::format!("[sexport.sync.graft] id={id} mods={}", mods.len()));
                self.s.say(ui, &alloc::format!("Grafting {} as on your other device{}…", g.title, if mods.is_empty() { String::new() } else { alloc::format!(", with {} mods", mods.len()) }));
                self.s.jobs_changed(ui, true);
            }
            Do::Forget(id) => {
                self.s.elsewhere.games.retain(|g| g.id != id);
                self.s.elsewhere.mods.retain(|m| m.game != id);
                self.save_sync(p);
                self.s.refresh(ui);
            }
            Do::Update(id) => {
                let Some(g) = self.s.library.get(&id).cloned() else { return false };
                if g.repo.is_empty() || self.s.queue.busy(&id) { return false; }
                self.s.queue.add(Job::update(&id, &g.title, &g.repo, &g.version, p.ticks_ms()));
                self.s.jobs_changed(ui, true);
            }
            Do::Cancel(id) => {
                let active = self.s.queue.active().is_some_and(|j| j.id == id);
                if active && !matches!(core::mem::replace(&mut self.net, Net::Idle), Net::Idle) { p.net_cancel(); }
                if let Some(j) = self.s.queue.jobs.iter_mut().find(|j| j.id == id) { j.cancel(); }
                let _ = p.disk().remove(&part_of(&id));
                self.s.jobs_changed(ui, true);
            }
            Do::Prune(id) => {
                let Some(g) = self.s.library.get(&id).cloned() else { return false };
                if let Err(e) = self.backup(ui, p, &g, false) { self.s.say(ui, &alloc::format!("{} was not pruned: its saves couldn't be backed up ({e})", g.title)); return false; }
                match disk::remove_tree(p.disk(), &g.folder()) {
                    Ok(()) => {
                        self.s.library.remove(&id);
                        self.save_library(p);
                        let _ = p.disk().remove(&files::manifest_path(&id));
                        let _ = p.disk().remove(&disk::join(library::COVERS, &id));
                        self.s.open(ui, Page::Library);
                        self.s.say(ui, &alloc::format!("Pruned {}; its saves stay backed up", g.title));
                    }
                    Err(e) => self.s.say(ui, &alloc::format!("Couldn't prune {}: {e}", g.title)),
                }
            }
            Do::Backup(id) => { if let Some(g) = self.s.library.get(&id).cloned() { let _ = self.backup(ui, p, &g, true); } }
            Do::Restore { id, backup } => {
                let Some(g) = self.s.library.get(&id).cloned() else { return false };
                let zip = disk::join(&g.backups_folder(), &backup);
                // What is there now is kept first.
                if let Err(e) = self.backup(ui, p, &g, false) { self.s.say(ui, &alloc::format!("Nothing was restored: the current saves couldn't be backed up ({e})")); return false; }
                match saves::restore(p.disk(), &zip, &g.saves_folder()) {
                    Ok(n) => { p.log(&alloc::format!("[sexport.restore] id={id} files={n}")); self.s.say(ui, &alloc::format!("Restored {n} save files")); }
                    Err(e) => self.s.say(ui, &alloc::format!("Restore failed: {e}")),
                }
                self.list_backups(ui, p, &id);
            }
            Do::Export { id, backup } => {
                let Some(g) = self.s.library.get(&id).cloned() else { return false };
                match p.export(&disk::join(&g.backups_folder(), &backup), &backup) {
                    Ok(true) => self.s.say(ui, "Backup exported"),
                    Ok(false) => {}
                    Err(e) => self.s.say(ui, &e),
                }
            }
            Do::Import(id) => {
                let Some(g) = self.s.library.get(&id).cloned() else { return false };
                let _ = disk::mkdirs(p.disk(), &g.backups_folder());
                let to = disk::join(&g.backups_folder(), &saves::name_for(&id, p.civil_ms()));
                match p.import(&to, 1 << 30) { Ok(true) => self.s.say(ui, "Backup imported; Restore puts it in place"), Ok(false) => {} Err(e) => self.s.say(ui, &e) }
                self.list_backups(ui, p, &id);
            }
            Do::Cover(id) => {
                let _ = disk::mkdirs(p.disk(), library::COVERS);
                match p.import(&disk::join(library::COVERS, &id), 16 << 20) { Ok(true) => self.load_cover(ui, p, &id), Ok(false) => {} Err(e) => self.s.say(ui, &e) }
            }
            Do::Folder(id) => {
                let Some(g) = self.s.library.get(&id) else { return false };
                let f = g.folder();
                if !p.show_folder(&f) { self.s.say(ui, &alloc::format!("The game's files are in {f}")); }
            }
            Do::Opened(id) => {
                self.list_backups(ui, p, &id);
                if self.s.cloud.store.is_some() && self.s.cloud_list.is_none() && !self.cloud_next.contains(&CloudWant::Refresh) && self.cloud.is_none() { self.cloud_next.push_back(CloudWant::Refresh); }
            }
            Do::CloudSetup(store) => {
                p.log(&alloc::format!("[sexport.cloud.setup] on={}", store.is_some() as u8));
                self.s.cloud.store = store;
                if self.s.cloud.store.is_none() { self.s.cloud.auto = false; }
                self.cloud_next.clear();
                self.s.cloud_list = None;
                self.save_cloud(p);
                let words = match &self.s.cloud.store { Some(st) => alloc::format!("Cloud saves go to {}. Sign-in: {}.", st.words(), st.key_help()), None => "Cloud saves are off".into() };
                self.s.set_cloud(ui, None, "");
                self.s.say(ui, &words);
                if self.s.cloud.store.is_some() { self.cloud_next.push_back(CloudWant::Refresh); }
            }
            Do::CloudAuto(on) => { self.s.cloud.auto = on && self.s.cloud.store.is_some(); self.save_cloud(p); }
            Do::CloudRefresh => { if !self.cloud_next.contains(&CloudWant::Refresh) { self.cloud_next.push_back(CloudWant::Refresh); } }
            Do::CloudUpload { id, backup } => { self.cloud_next.push_back(CloudWant::Upload { game: id, name: backup }); }
            Do::CloudDownload { id, name } => { self.cloud_next.push_back(CloudWant::Download { game: id, name }); }
            Do::UpdateAll => {
                let games: Vec<String> = self.s.library.games.iter().filter(|g| !g.is_system() && !g.repo.is_empty()).map(|g| g.id.clone()).collect();
                let mods: Vec<(String, String)> = self.s.library.mods.iter().filter(|m| !matches!(m.source, mods::Source::Url(_))).map(|m| (m.game.clone(), m.key.clone())).collect();
                p.log(&alloc::format!("[sexport.updateall] games={} mods={}", games.len(), mods.len()));
                for id in games { self.act(ui, p, Do::Update(id)); }
                for (game, key) in mods { self.act(ui, p, Do::UpdateMod { game, key }); }
                self.s.say(ui, "Checking every game and mod for updates…");
            }
            Do::Verify(id) => {
                let Some(g) = self.s.library.get(&id).cloned() else { return false };
                if self.s.queue.busy(&id) { self.s.say(ui, "Wait for the download to finish, then verify"); return false; }
                let r = files::check(p.disk(), &g);
                p.log(&alloc::format!("[sexport.verify] id={id} ok={} {}", r.as_ref().is_ok_and(|r| r.ok()) as u8, r.as_ref().map(|r| r.words()).unwrap_or_else(|e| e.clone())));
                self.s.set_verify(ui, &id, r);
            }
            Do::Repair(id) => {
                let Some(g) = self.s.library.get(&id).cloned() else { return false };
                if g.repo.is_empty() || self.s.queue.busy(&id) { return false; }
                self.s.queue.add(Job::repair(&id, &g.title, &g.repo, &g.version, p.ticks_ms()));
                self.s.say(ui, &alloc::format!("Repairing {}: grafting {} again…", g.title, g.version));
                self.s.jobs_changed(ui, true);
            }
            Do::Storage => {
                let rooms = files::room(p.disk(), &self.s.library);
                self.s.set_room(ui, rooms);
            }
            Do::SaveLibrary => self.save_library(p),
            Do::Quit => return true,
            Do::LoadMods(game) => {
                for site in mods::sites(&game) {
                    let id = job::list_job_id(&game, &site);
                    if !self.s.queue.busy(&id) && !self.s.mod_lists.contains_key(&id) { self.s.queue.add(Job::mod_list(&game, &site, p.ticks_ms())); }
                }
                self.s.jobs_changed(ui, true);
            }
            Do::GraftMod { game, package } => self.graft_package(ui, p, &game, &package),
            Do::AddMod { game, link } => match mods::parse_link(&link) {
                Some(mods::Link::Source(mods::Source::Thunderstore { community, package })) => {
                    let site = mods::Site::Thunderstore(community.clone());
                    if mods::home(&game).community != Some(community.as_str()) { self.s.say(ui, "That Thunderstore mod is for another game"); return false; }
                    if !self.s.mod_lists.contains_key(&job::list_job_id(&game, &site)) { self.s.say(ui, "Thunderstore's list is still loading; try again in a moment"); return self.act(ui, p, Do::LoadMods(game)); }
                    self.graft_package(ui, p, &game, &package);
                }
                Some(mods::Link::Source(src)) => { let j = Job::mod_source(&game, &src, p.ticks_ms()); self.queue_mod(ui, j); }
                Some(mods::Link::Nxm { domain, id, file, key, expires }) => { let j = Job::mod_nxm(&game, &domain, id, file, &key, expires, p.ticks_ms()); self.queue_mod(ui, j); }
                None => self.s.say(ui, "Sexport can't graft a mod from that link"),
            },
            Do::UpdateMod { game, key } => {
                let Some(m) = self.s.library.mods_of(&game).find(|m| m.key == key).cloned() else { return false };
                match &m.source {
                    mods::Source::Thunderstore { package, community } => {
                        if !self.s.mod_lists.contains_key(&job::list_job_id(&game, &mods::Site::Thunderstore(community.clone()))) {
                            self.s.say(ui, "Thunderstore's list is still loading; try again in a moment");
                            return self.act(ui, p, Do::LoadMods(game));
                        }
                        self.graft_package(ui, p, &game, &package.clone());
                    }
                    src => {
                        let mut j = Job::mod_source(&game, src, p.ticks_ms());
                        if !matches!(src, mods::Source::Url(_)) { j.installed = Some(m.version.clone()); }
                        self.queue_mod(ui, j);
                    }
                }
            }
            Do::ToggleMod { game, key, on } => {
                let Some(g) = self.s.library.get(&game).cloned() else { return false };
                let home = mods::home(&game);
                let others: BTreeSet<String> = if on { mods::owned(&self.s.library.mods, &game, &key) } else { BTreeSet::new() };
                let Some(m) = self.s.library.mod_mut(&game, &key) else { return false };
                if on && m.files.iter().any(|f| others.contains(f)) { self.s.say(ui, "Another mod has the same files; switch that one off first"); self.s.refresh(ui); return false; }
                let mut m2 = m.clone();
                let r = mods::set_enabled(p.disk(), &mut m2, &home, &g, on);
                match r {
                    Ok(()) => {
                        let title = m2.title.clone();
                        self.s.library.put_mod(m2);
                        self.save_library(p);
                        self.s.say(ui, &alloc::format!("{title} is {}", if on { "on" } else { "off" }));
                    }
                    Err(e) => self.s.say(ui, &alloc::format!("Couldn't switch it: {e}")),
                }
                self.s.refresh(ui);
            }
            Do::PruneMod { game, key } => {
                let Some(g) = self.s.library.get(&game).cloned() else { return false };
                let Some(m) = self.s.library.remove_mod(&game, &key) else { return false };
                mods::prune(p.disk(), &m, &mods::home(&game), &g);
                self.save_library(p);
                p.log(&alloc::format!("[sexport.mod.pruned] game={game} key={key}"));
                self.s.say(ui, &alloc::format!("Pruned {}", m.title));
                self.s.refresh(ui);
            }
        }
        false
    }

    fn save_cloud(&mut self, p: &mut dyn Platform) {
        let text = self.s.cloud.to_text();
        if let Err(e) = disk::write_all(p.disk(), cloud::SETTINGS, text.as_bytes()) { p.log(&alloc::format!("[sexport.cloud.save.failed] {e}")); }
        self.save_sync(p);
    }

    /// Moves the cloud operation along: a few exchange steps at most per turn.
    fn cloud_pump(&mut self, ui: &mut Ui, p: &mut dyn Platform) {
        let budget = p.ticks_ms() + 8;
        loop {
            match core::mem::replace(&mut self.net, Net::Idle) {
                Net::Idle => {
                    if self.cloud.as_ref().is_some_and(|t| t.is_finished()) { self.cloud_done(ui, p); continue; }
                    if self.cloud.is_none() { if self.cloud_begin(ui, p) { continue; } break; }
                    let Some(r) = self.cloud.as_ref().and_then(|t| t.request()) else { break };
                    match p.net_start(&r) {
                        Ok(()) => self.net = Net::Cloud { status: 0, body: Vec::new(), max: r.max },
                        Err(e) => if let Some(t) = self.cloud.as_mut() { t.fail(e); },
                    }
                }
                Net::Cloud { mut status, mut body, max } => {
                    let fail = |dr: &mut Driver, why: String| if let Some(t) = dr.cloud.as_mut() { t.fail(why); };
                    match p.net_poll() {
                        NetEvent::Pending => { self.net = Net::Cloud { status, body, max }; if p.net_quiet() { break; } }
                        NetEvent::Head { location: Some(l), .. } => { p.net_cancel(); fail(self, alloc::format!("The reply sent Sexport to {l}: give that address instead")); }
                        NetEvent::Head { status: s, .. } => { status = s; self.net = Net::Cloud { status, body, max }; }
                        NetEvent::Bytes(b) => {
                            if body.len() + b.len() > max { p.net_cancel(); fail(self, "The reply was larger than expected".into()); }
                            else { body.extend_from_slice(&b); self.net = Net::Cloud { status, body, max }; }
                        }
                        NetEvent::End => if let Some(t) = self.cloud.as_mut() { t.reply(status, &body); },
                        NetEvent::Failed(e) => fail(self, e),
                    }
                }
                other => { self.net = other; break; }
            }
            if p.ticks_ms() >= budget { break; }
        }
    }

    /// Starts the next cloud operation; false when none waits.
    fn cloud_begin(&mut self, ui: &mut Ui, p: &mut dyn Platform) -> bool {
        let Some(want) = self.cloud_next.pop_front() else { return false };
        if let CloudWant::Steam(a) = want {
            self.s.set_owned(ui, None, "Fetching your Steam library…");
            self.cloud = Some(Side::Steam(stores::SteamFetch::new(&a)));
            return true;
        }
        let Some(store) = self.s.cloud.store.clone() else { self.cloud_next.clear(); self.s.say(ui, "Set up cloud saves first (Storage → Cloud Saves)"); return true };
        let task = match want {
            CloudWant::Refresh => cloud::Task::refresh(store),
            CloudWant::Download { game, name } => cloud::Task::download(store, &game, &name),
            CloudWant::Steam(_) => return true,
            CloudWant::Upload { game, name } => {
                let Some(g) = self.s.library.get(&game).cloned() else { return true };
                let zip = disk::join(&g.backups_folder(), &name);
                let sealed = disk::join(&disk::join(cloud::SEALED, &game), &alloc::format!("{name}.sealed"));
                let made = disk::mkdirs(p.disk(), disk::parent(&sealed)).and_then(|_| p.seal(&zip, &sealed)).and_then(|_| disk::read_all(p.disk(), &sealed, cloud::FILE_MAX as u64 + 1));
                let _ = p.disk().remove(&sealed);
                match made {
                    Ok(bytes) => cloud::Task::upload(store, &game, &name, bytes),
                    Err(e) => { p.log(&alloc::format!("[sexport.cloud] op=upload ok=0 sealed=0 id={game}")); self.s.set_cloud(ui, None, &alloc::format!("Not uploaded: the save couldn't be sealed ({e})")); return true; }
                }
            }
        };
        self.s.set_cloud(ui, None, &task.words());
        self.cloud = Some(Side::Cloud(task));
        true
    }

    fn steam_done(&mut self, ui: &mut Ui, p: &mut dyn Platform, f: stores::SteamFetch) {
        p.log(&alloc::format!("[sexport.steam] ok={} games={}", (f.step == stores::Step::Done) as u8, f.games.len()));
        match f.step {
            stores::Step::Done => {
                if f.id != 0 { self.s.steam_id = Some(f.id); let _ = disk::write_all(p.disk(), stores::STEAM_ID, alloc::format!("{}\n", f.id).as_bytes()); }
                let n = f.games.len();
                let mut all = self.s.owned.clone();
                stores::replace(&mut all, stores::Shop::Steam, f.games);
                self.save_owned(p, &all);
                self.s.set_owned(ui, Some(all), &alloc::format!("{n} games on Steam"));
            }
            stores::Step::Failed(w) => { self.s.set_owned(ui, None, &w); self.s.say(ui, &w); }
            _ => {}
        }
    }

    fn save_owned(&mut self, p: &mut dyn Platform, all: &[stores::Owned]) {
        if let Err(e) = disk::write_all(p.disk(), stores::OWNED, stores::to_text(all).as_bytes()) { p.log(&alloc::format!("[sexport.owned.save.failed] {e}")); }
    }

    fn cloud_done(&mut self, ui: &mut Ui, p: &mut dyn Platform) {
        let mut t = match self.cloud.take() {
            Some(Side::Cloud(t)) => t,
            Some(Side::Steam(f)) => return self.steam_done(ui, p, f),
            None => return,
        };
        let ok = t.step == cloud::Step::Done;
        let mut words = t.words();
        if let (true, Some(data)) = (ok, t.got.take()) {
            // A download: open the sealed copy into the game's backups, beside the rest.
            let opened = self.s.library.get(&t.game).cloned().ok_or_else(|| "That game isn't in the library".to_string()).and_then(|g| {
                let to = disk::join(&g.backups_folder(), &t.name);
                if p.disk().size(&to).is_some() { return Ok(()); }
                let sealed = disk::join(&disk::join(cloud::SEALED, &t.game), &alloc::format!("{}.sealed", t.name));
                let r = disk::mkdirs(p.disk(), disk::parent(&sealed)).and_then(|_| disk::write_all(p.disk(), &sealed, &data))
                    .and_then(|_| disk::mkdirs(p.disk(), &g.backups_folder())).and_then(|_| p.open(&sealed, &to));
                let _ = p.disk().remove(&sealed);
                if r.is_err() { let _ = p.disk().remove(&to); }
                r
            });
            words = match opened { Ok(()) => "Downloaded from the cloud: it's among the backups, ready to restore".into(), Err(e) => alloc::format!("Downloaded, but it couldn't be opened ({e})") };
            let g = t.game.clone();
            self.list_backups(ui, p, &g);
        }
        let op = match t.op { cloud::Op::Refresh => "refresh", cloud::Op::Upload => "upload", cloud::Op::Download => "download" };
        p.log(&alloc::format!("[sexport.cloud] op={op} ok={} id={} words={words}", ok as u8, t.game));
        self.s.set_cloud(ui, t.index.take(), &words);
        if t.op != cloud::Op::Refresh || !ok { self.s.say(ui, &words); }
    }

    /// Gives a new mod job its own key: a running download for another source counts as taken.
    fn rekey_mod(&self, j: &mut Job) {
        let Target::Mod { game, source, .. } = &j.target else { return };
        let (game, source) = (game.clone(), source.clone());
        let q = &self.s.queue;
        j.rekey(&self.s.library.mods, &|k| q.jobs.iter().any(|o| !o.is_finished() && o.id == job::mod_job_id(&game, k)
            && !matches!(&o.target, Target::Mod { source: s, .. } if *s == source)));
    }

    fn queue_mod(&mut self, ui: &mut Ui, mut j: Job) {
        self.rekey_mod(&mut j);
        if self.s.queue.busy(&j.id) { return; }
        let title = j.title.clone();
        self.s.queue.add(j);
        self.s.say(ui, &alloc::format!("Grafting {title}…"));
        self.s.jobs_changed(ui, true);
    }

    /// A Thunderstore package and the packages it needs that aren't grafted yet.
    fn graft_package(&mut self, ui: &mut Ui, p: &mut dyn Platform, game: &str, package: &str) {
        let Some(c) = mods::home(game).community else { return };
        let Some(list) = self.s.mod_lists.get(&job::list_job_id(game, &mods::Site::Thunderstore(c.into()))) else { return };
        let have: BTreeSet<String> = self.s.library.mods_of(game).map(|m| m.key.clone()).collect();
        let (order, missing) = mods::with_deps(list, package, &|n| have.contains(n));
        let jobs: Vec<Job> = order.iter().map(|pkg| Job::mod_package(game, c, pkg, p.ticks_ms())).collect();
        if !missing.is_empty() { self.s.say(ui, &alloc::format!("Thunderstore doesn't list {}, which this mod needs", missing.join(", "))); }
        // Dependencies go in first: the queue works oldest first.
        for mut j in jobs { self.rekey_mod(&mut j); if !self.s.queue.busy(&j.id) { self.s.queue.add(j); } }
        self.s.jobs_changed(ui, true);
    }
}
