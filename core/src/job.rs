// SPDX-License-Identifier: GPL-3.0-only
//! One graft (install or update) as steps, without any I/O: ask GitHub for the
//! release, pick the file, find its checksum, download it while hashing, check the
//! hash, unpack. main.rs moves the bytes; the host tests drive it with canned replies.
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::library::Checked;
use crate::mods::{self, Package};
use crate::release::{self, Choice, Release};
use crate::verify::{self, Hash, Hasher};

/// Replies to API questions are small; anything larger is refused.
pub const API_MAX: usize = 4 << 20;
/// How many redirects one download may follow (GitHub sends one, to its file store).
pub const REDIRECTS_MAX: u8 = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Asking GitHub for the newest release.
    Release,
    /// Fetching the developer's checksum file.
    Sums,
    /// Asking the mod site for the file's download address.
    Link,
    /// Downloading the release file.
    File,
    /// Unpacking into the game's folder (main.rs does it, then calls `unpacked`).
    Unpack,
    Done,
    Failed(String),
    Cancelled,
}

/// What main.rs should do next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Want {
    /// Fetch `url` whole (a JSON or checksum reply).
    Fetch(String),
    /// Download `url` to the job's file, a piece at a time, at most `max` bytes.
    Download { url: String, max: u64 },
    Unpack,
    Nothing,
}

/// What a job brings in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A game (the job's id is the game's id).
    Game,
    /// A mod of `game`, kept under `key`.
    Mod { game: String, key: String, source: mods::Source },
    /// A mod site's list for `game`; the list ends up in [`Job::packages`] and
    /// nothing is downloaded.
    ModList { game: String, site: mods::Site },
}

/// The job id of a mod: never a game's id, which has no `~`.
pub fn mod_job_id(game: &str, key: &str) -> String { alloc::format!("{game}~{key}") }
/// The job id of a game's list from a mod site (also the list's key in the window).
pub fn list_job_id(game: &str, site: &mods::Site) -> String { alloc::format!("{game}~list-{}", site.word()) }

#[derive(Clone, Debug)]
pub struct Job {
    pub id: String,
    pub title: String,
    pub repo: String,
    pub step: Step,
    pub release: Option<Release>,
    pub asset: Option<(usize, Choice)>,
    /// The hash the download must have, and who vouches for it.
    pub expected: Option<(Hash, Checked)>,
    pub checked: Checked,
    pub got: u64,
    pub total: u64,
    pub sha256: Option<Hash>,
    url: String,
    redirects: u8,
    hasher: Hasher,
    /// When the job started (ms since boot), for speed.
    pub started_ms: u64,
    /// For an update check: the version already grafted. The same tag again ends the
    /// job with `up_to_date` instead of downloading.
    pub installed: Option<String>,
    pub up_to_date: bool,
    pub target: Target,
    /// A Thunderstore mod's version, known before the download (it has no release).
    pub tag: String,
    /// A mod list job's packages, once fetched.
    pub packages: Option<Vec<Package>>,
    /// The first address, for Try Again (redirects change `url`).
    start: String,
    /// A mod file's name, when it isn't a release asset (GameBanana, Nexus Mods).
    pub file_name: String,
}

impl Job {
    pub fn new(id: &str, title: &str, repo: &str, now_ms: u64) -> Job {
        Job { id: id.into(), title: title.into(), repo: repo.into(), step: Step::Release, release: None, asset: None, expected: None,
            checked: Checked::Unchecked, got: 0, total: 0, sha256: None, url: release::latest_url(repo), redirects: 0, hasher: Hasher::new(), started_ms: now_ms, installed: None, up_to_date: false,
            target: Target::Game, tag: String::new(), packages: None, start: String::new(), file_name: String::new() }
    }
    /// Fetches a mod site's list for `game`.
    pub fn mod_list(game: &str, site: &mods::Site, now_ms: u64) -> Job {
        let mut j = Job::new(&list_job_id(game, site), site.name(), "", now_ms);
        j.url = site.list_url();
        j.start = j.url.clone();
        j.target = Target::ModList { game: game.into(), site: site.clone() };
        j
    }
    /// Downloads a Thunderstore package for `game`. Thunderstore lists no checksum, so
    /// only the secure connection vouches for it (as the person is told).
    pub fn mod_package(game: &str, community: &str, p: &Package, now_ms: u64) -> Job {
        let source = mods::Source::Thunderstore { community: community.into(), package: p.full_name.clone() };
        let key = mods::key_for(&source);
        let mut j = Job::new(&mod_job_id(game, &key), &p.title(), "", now_ms);
        j.url = p.download_url.clone();
        j.start = p.download_url.clone();
        j.tag = p.version.clone();
        j.target = Target::Mod { game: game.into(), key, source };
        j.step = Step::File;
        j
    }
    /// A mod from GitHub (newest release), GameBanana, Nexus Mods or a plain address.
    /// A Thunderstore package goes through [`Job::mod_package`] (it needs the list).
    pub fn mod_source(game: &str, source: &mods::Source, now_ms: u64) -> Job {
        let key = mods::key_for(source);
        let title = match source { mods::Source::GitHub(r) => r.rsplit('/').next().unwrap_or(r).to_string(), _ => key.clone() };
        let mut j = Job::new(&mod_job_id(game, &key), &title, if let mods::Source::GitHub(r) = source { r } else { "" }, now_ms);
        match source.first_url() {
            Some(u) => j.url = u,
            None => { if let mods::Source::Url(u) = source { j.url = u.clone(); } j.step = Step::File; }
        }
        j.start = j.url.clone();
        j.target = Target::Mod { game: game.into(), key, source: source.clone() };
        j
    }
    /// One Nexus Mods file from an `nxm://` link.
    pub fn mod_nxm(game: &str, domain: &str, id: u64, file: u64, key: &str, expires: u64, now_ms: u64) -> Job {
        let source = mods::Source::Nexus { domain: domain.into(), id };
        let mut j = Job::mod_source(game, &source, now_ms);
        j.url = mods::nexus_link_url(domain, id, file, Some((key, expires)));
        j.start = j.url.clone();
        j.step = Step::Link;
        j
    }
    /// The same job again, from the start (Try Again).
    pub fn again(&self, now_ms: u64) -> Job {
        match &self.target {
            Target::Game => match &self.installed { Some(v) => Job::update(&self.id, &self.title, &self.repo, v, now_ms), None => Job::new(&self.id, &self.title, &self.repo, now_ms) },
            Target::ModList { game, site } => Job::mod_list(game, site, now_ms),
            Target::Mod { .. } => {
                let first = match (&self.target, self.start.contains("download_link.json?")) { (_, true) => Step::Link, (Target::Mod { source, .. }, _) if source.first_url().is_some() => Step::Release, _ => Step::File };
                let mut j = Job { url: self.start.clone(), step: first, release: None, asset: None, expected: None, checked: Checked::Unchecked, got: 0, total: 0, sha256: None,
                    redirects: 0, hasher: Hasher::new(), started_ms: now_ms, up_to_date: false, ..self.clone() };
                if j.step != Step::File { j.file_name.clear(); }
                j
            }
        }
    }
    /// The secret a request to `url` needs (Nexus Mods' API wants the person's key).
    pub fn secret(&self) -> Option<mods::Secret> { self.url.starts_with("https://api.nexusmods.com/").then(mods::nexus_key) }
    /// The file name the download's address ends with (`mod.zip` from `…/mod.zip?x=1`).
    pub fn url_name(&self) -> String {
        let u = if self.start.is_empty() { self.url.as_str() } else { self.start.as_str() };
        let u = match &self.target { Target::Mod { source: mods::Source::Url(a), .. } => a.as_str(), _ => u };
        u.split(['?', '#']).next().unwrap_or("").trim_end_matches('/').rsplit('/').next().unwrap_or("").into()
    }
    /// Gives a mod job the key its mod has or will have, so a same-named mod from another
    /// source gets its own job, files and progress (see [`mods::free_key_with`]).
    pub fn rekey(&mut self, mods: &[mods::Mod], taken: &dyn Fn(&str) -> bool) {
        let Target::Mod { game, key, source } = &mut self.target else { return };
        let k = mods::free_key_with(mods, game, key, source, taken);
        self.id = mod_job_id(game, &k);
        *key = k;
    }
    pub fn is_mod(&self) -> bool { matches!(self.target, Target::Mod { .. }) }
    /// The game a job is for.
    pub fn game(&self) -> &str { match &self.target { Target::Game => &self.id, Target::Mod { game, .. } | Target::ModList { game, .. } => game } }
    /// The most a whole reply may be.
    pub fn fetch_max(&self) -> usize { if matches!(self.target, Target::ModList { .. }) { mods::LIST_MAX } else { API_MAX } }
    /// Grafts version `tag` of a game again (Repair), over its files.
    pub fn repair(id: &str, title: &str, repo: &str, tag: &str, now_ms: u64) -> Job {
        let mut j = Job::new(id, title, repo, now_ms);
        j.url = release::tag_url(repo, tag);
        j
    }
    /// An update check for a game grafted at `version`.
    pub fn update(id: &str, title: &str, repo: &str, version: &str, now_ms: u64) -> Job {
        let mut j = Job::new(id, title, repo, now_ms);
        j.installed = Some(version.into());
        j
    }
    pub fn is_finished(&self) -> bool { matches!(self.step, Step::Done | Step::Failed(_) | Step::Cancelled) }
    pub fn asset_name(&self) -> &str { self.asset_ref().map_or("", |a| a.name.as_str()) }
    fn asset_ref(&self) -> Option<&release::Asset> { self.release.as_ref()?.assets.get(self.asset?.0) }
    pub fn version(&self) -> &str { self.release.as_ref().map_or(self.tag.as_str(), |r| r.tag.as_str()) }

    pub fn want(&self) -> Want {
        match self.step {
            Step::Release | Step::Sums | Step::Link => Want::Fetch(self.url.clone()),
            Step::File => Want::Download { url: self.url.clone(), max: if self.total > 0 { self.total } else { 8 << 30 } },
            Step::Unpack => Want::Unpack,
            _ => Want::Nothing,
        }
    }

    pub fn fail(&mut self, why: impl Into<String>) { self.step = Step::Failed(why.into()); }
    pub fn cancel(&mut self) { if !self.is_finished() { self.step = Step::Cancelled; } }

    /// A redirect during any fetch: true if the job follows it (fetch again at `want`).
    pub fn redirect(&mut self, location: &str) -> bool {
        self.redirects += 1;
        if self.redirects > REDIRECTS_MAX { self.fail("The download went round in redirects"); return false; }
        match sex_fetch::join(&self.url, location) {
            Some(u) if u.starts_with("https://") => { self.url = u; if self.step == Step::File { self.got = 0; self.hasher = Hasher::new(); } true }
            _ => { self.fail("The download was sent somewhere that is not a secure address"); false }
        }
    }

    /// A whole reply for a [`Want::Fetch`].
    pub fn fetched(&mut self, status: u16, body: &[u8]) {
        match self.step {
            Step::Release if matches!(self.target, Target::ModList { .. }) => {
                let Target::ModList { site, .. } = &self.target else { return };
                if status != 200 { return self.fail(alloc::format!("{} answered {status}", site.name())); }
                match site.parse(&String::from_utf8_lossy(body)) {
                    Ok(list) => { self.packages = Some(list); self.step = Step::Done; }
                    Err(e) => self.fail(e),
                }
            }
            Step::Release if matches!(&self.target, Target::Mod { source: mods::Source::GameBanana(_) | mods::Source::Nexus { .. }, .. }) => {
                let Target::Mod { game, source, .. } = self.target.clone() else { return };
                let nexus = matches!(source, mods::Source::Nexus { .. });
                if nexus && (status == 401 || status == 403) { return self.fail("Nexus Mods refused the API key in Leeloo's keychain: check it there"); }
                if status == 404 { return self.fail(alloc::format!("{} has no such mod", source.site())); }
                if status == 429 { return self.fail(alloc::format!("{}'s limit for now is used up; try again later", source.site())); }
                let text = String::from_utf8_lossy(body);
                let (name, version, files) = if nexus {
                    match mods::parse_nexus_files(&text) { Ok(f) => (String::new(), String::new(), f), Err(e) => return self.fail(e) }
                } else {
                    match mods::parse_gamebanana_mod(&text) { Ok(t) => t, Err(e) => return self.fail(e) }
                };
                let Some(f) = mods::pick_file(&files, &mods::home(&game)).cloned() else { return self.fail(alloc::format!("The mod has no file this game can use on {}", source.site())) };
                if !name.is_empty() { self.title = name; }
                self.tag = if !f.version.is_empty() { f.version.clone() } else if !version.is_empty() { version } else { alloc::format!("file {}", f.id) };
                if self.installed.as_deref() == Some(self.tag.as_str()) { self.up_to_date = true; self.step = Step::Done; return; }
                self.file_name = f.name.clone();
                self.total = 0;
                self.redirects = 0;
                match &source {
                    mods::Source::Nexus { domain, id } => { self.url = mods::nexus_link_url(domain, *id, f.id, None); self.step = Step::Link; }
                    _ => { self.url = f.url.clone(); self.step = Step::File; }
                }
            }
            Step::Link => {
                if status == 403 { return self.fail("Nexus Mods only gives download addresses to Premium members: use the mod's \"Mod Manager Download\" button and paste that nxm:// link"); }
                if status == 401 { return self.fail("Nexus Mods refused the API key in Leeloo's keychain: check it there"); }
                if status == 410 { return self.fail("The nxm:// link has expired: press \"Mod Manager Download\" on Nexus Mods again"); }
                let Some(u) = mods::parse_nexus_link(&String::from_utf8_lossy(body)) else { return self.fail("Nexus Mods gave no download address") };
                if self.file_name.is_empty() { self.file_name = u.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or("").into(); }
                self.url = u;
                self.redirects = 0;
                self.step = Step::File;
            }
            Step::Release => {
                let text = String::from_utf8_lossy(body);
                let r = match release::parse_release(&text) {
                    Ok(r) => r,
                    Err(e) => return self.fail(if status == 404 { "This project has no published release" } else if status == 403 || status == 429 { "GitHub's hourly limit for this address is used up; try again later" } else { e }),
                };
                if self.installed.as_deref() == Some(r.tag.as_str()) {
                    self.up_to_date = true;
                    self.release = Some(r);
                    self.step = Step::Done;
                    return;
                }
                let picked = match &self.target {
                    Target::Mod { game, .. } => mods::pick_asset(&r, &mods::home(game)).map(|i| {
                        // A mod's file runs nowhere by itself: only how it is packed matters.
                        let packing = release::classify(&r.assets[i].name).map_or(release::Packing::Plain, |c| c.packing);
                        (i, Choice { build: release::Build::Linux, packing, score: 0 })
                    }),
                    _ => release::pick(&r),
                };
                let Some((i, c)) = picked else {
                    return self.fail(if self.is_mod() { alloc::format!("Release {} has no mod file in it", r.tag) }
                        else { alloc::format!("Release {} has no build for this machine (no SexOS or x86-64 Linux file)", r.tag) });
                };
                let a = &r.assets[i];
                self.total = a.size;
                self.asset = Some((i, c));
                if let Some(h) = a.digest { self.expected = Some((h, Checked::GitHub)); }
                let sums = if self.expected.is_none() { release::sums_for(&r, i) } else { None };
                self.redirects = 0;
                match sums {
                    Some(s) => { self.url = r.assets[s].url.clone(); self.step = Step::Sums; }
                    None => { self.url = a.url.clone(); self.step = Step::File; }
                }
                self.release = Some(r);
            }
            Step::Sums => {
                let (Some(r), Some((i, _))) = (self.release.as_ref(), self.asset) else { return self.fail("lost the release") };
                if status == 200 {
                    let single = release::sums_for(r, i).is_some_and(|s| release::sums_is_single(r, s));
                    if let Some(h) = verify::find_in_sums(&String::from_utf8_lossy(body), &r.assets[i].name, single) { self.expected = Some((h, Checked::Sums)); }
                }
                self.url = r.assets[i].url.clone();
                self.redirects = 0;
                self.step = Step::File;
            }
            _ => {}
        }
    }

    /// The download's head arrived: refuse a wrong status or a size that disagrees.
    pub fn head(&mut self, status: u16, length: Option<u64>) -> bool {
        if status != 200 { self.fail(alloc::format!("The download answered {status}")); return false; }
        if let (Some(n), true) = (length, self.total > 0) { if n != self.total { self.fail("The download is not the size the release lists"); return false; } }
        if self.total == 0 { self.total = length.unwrap_or(0); }
        true
    }

    /// Bytes of the download, in order (main.rs writes them to the file too).
    pub fn bytes(&mut self, b: &[u8]) {
        self.hasher.update(b);
        self.got += b.len() as u64;
        if self.total > 0 && self.got > self.total { self.fail("The download is larger than the release lists"); }
    }

    /// The download ended: check its size and hash.
    pub fn downloaded(&mut self) {
        if self.step != Step::File { return; }
        if self.total > 0 && self.got != self.total { return self.fail("The download ended early"); }
        let h = core::mem::take(&mut self.hasher).finish();
        self.sha256 = Some(h);
        match self.expected {
            Some((want, by)) if want == h => { self.checked = by; self.step = Step::Unpack; }
            Some(_) => self.fail("The download's SHA-256 does not match the release: it was deleted, not installed"),
            None => { self.checked = Checked::Unchecked; self.step = Step::Unpack; }
        }
    }

    pub fn unpacked(&mut self, result: Result<(), String>) {
        match result { Ok(()) => self.step = Step::Done, Err(e) => self.fail(e) }
    }

    /// `12.5 MB of 40 MB`, `Checking…`.
    pub fn words(&self) -> String {
        match &self.step {
            Step::Release => match &self.target {
                Target::ModList { site, .. } => alloc::format!("Asking {} for its mods…", site.name()),
                Target::Mod { source: s @ (mods::Source::GameBanana(_) | mods::Source::Nexus { .. }), .. } => alloc::format!("Asking {} for the mod's files…", s.site()),
                _ => "Asking GitHub for the newest release…".into(),
            },
            Step::Link => "Asking for the download address…".into(),
            Step::Sums => "Fetching the checksum…".into(),
            Step::File if self.total > 0 => alloc::format!("{} of {}", crate::library::size(self.got), crate::library::size(self.total)),
            Step::File => alloc::format!("{} downloaded", crate::library::size(self.got)),
            Step::Unpack => "Unpacking…".into(),
            Step::Done if self.up_to_date => alloc::format!("Up to date ({})", self.version()),
            Step::Done if matches!(self.target, Target::ModList { .. }) => alloc::format!("{} mods", self.packages.as_ref().map_or(0, Vec::len)),
            Step::Done => alloc::format!("Grafted {}", self.version()),
            Step::Failed(e) => e.clone(),
            Step::Cancelled => "Cancelled".into(),
        }
    }

    /// 0..1 while downloading, `None` when there's no measure.
    pub fn fraction(&self) -> Option<f32> {
        match self.step {
            Step::File if self.total > 0 => Some((self.got as f64 / self.total as f64) as f32),
            Step::Unpack | Step::Done => Some(1.0),
            _ => None,
        }
    }
}

/// Every job, newest first.
#[derive(Default, Debug)]
pub struct Queue { pub jobs: Vec<Job> }

impl Queue {
    /// The job being worked on: the oldest unfinished one. Jobs are listed newest
    /// first, so a graft added while another downloads waits its turn and never takes
    /// over the exchange the older one started.
    pub fn active(&self) -> Option<&Job> { self.jobs.iter().rev().find(|j| !j.is_finished()) }
    pub fn active_mut(&mut self) -> Option<&mut Job> { self.jobs.iter_mut().rev().find(|j| !j.is_finished()) }
    pub fn for_game(&self, id: &str) -> Option<&Job> { self.jobs.iter().find(|j| j.id == id) }
    pub fn busy(&self, id: &str) -> bool { self.jobs.iter().any(|j| j.id == id && !j.is_finished()) }
    pub fn add(&mut self, j: Job) { self.jobs.retain(|o| o.id != j.id || !o.is_finished()); self.jobs.insert(0, j); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_graft_waits_for_the_active_one() {
        let mut q = Queue { jobs: Vec::new() };
        q.add(Job::new("first", "First", "o/first", 0));
        assert_eq!(q.active().map(|j| j.id.as_str()), Some("first"));
        q.add(Job::new("second", "Second", "o/second", 0));
        assert_eq!(q.jobs[0].id, "second", "newest is listed first");
        assert_eq!(q.active().map(|j| j.id.as_str()), Some("first"), "the older job keeps its exchange");
        q.active_mut().unwrap().cancel();
        assert_eq!(q.active().map(|j| j.id.as_str()), Some("second"));
    }
    fn release_json(digest: Option<&str>, sums: bool) -> String {
        let d = digest.map(|d| alloc::format!(",\"digest\":\"sha256:{d}\"")).unwrap_or_default();
        let s = if sums { ",{\"name\":\"SHA256SUMS\",\"size\":100,\"browser_download_url\":\"https://github.com/o/g/releases/download/v1/SHA256SUMS\"}" } else { "" };
        alloc::format!(r#"{{"tag_name":"v1","assets":[{{"name":"G-Windows.zip","size":3,"browser_download_url":"https://x/w"}},
            {{"name":"G-Linux-X64.zip","size":3,"browser_download_url":"https://github.com/o/g/releases/download/v1/G-Linux-X64.zip"{d}}}{s}]}}"#)
    }
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn a_github_digest_vouches_for_the_download() {
        let mut j = Job::new("g", "G", "o/g", 0);
        assert_eq!(j.want(), Want::Fetch("https://api.github.com/repos/o/g/releases/latest".into()));
        j.fetched(200, release_json(Some(ABC), true).as_bytes());
        assert_eq!(j.step, Step::File);
        assert_eq!(j.asset_name(), "G-Linux-X64.zip");
        assert!(j.redirect("https://objects.githubusercontent.com/abc?sig=1"));
        assert!(matches!(j.want(), Want::Download { ref url, max: 3 } if url.starts_with("https://objects.")));
        assert!(j.head(200, Some(3)));
        j.bytes(b"a"); j.bytes(b"bc");
        j.downloaded();
        assert_eq!((j.step.clone(), j.checked), (Step::Unpack, Checked::GitHub));
        j.unpacked(Ok(()));
        assert_eq!(j.words(), "Grafted v1");
    }

    #[test]
    fn a_checksum_file_vouches_when_github_lists_none() {
        let mut j = Job::new("g", "G", "o/g", 0);
        j.fetched(200, release_json(None, true).as_bytes());
        assert_eq!(j.step, Step::Sums);
        j.fetched(200, alloc::format!("{ABC}  G-Linux-X64.zip\n").as_bytes());
        assert_eq!(j.step, Step::File);
        j.head(200, None); j.bytes(b"abc"); j.downloaded();
        assert_eq!(j.checked, Checked::Sums);
    }

    #[test]
    fn a_wrong_hash_or_size_fails() {
        let mut j = Job::new("g", "G", "o/g", 0);
        j.fetched(200, release_json(Some(ABC), false).as_bytes());
        j.head(200, Some(3)); j.bytes(b"abd"); j.downloaded();
        assert!(matches!(j.step, Step::Failed(ref e) if e.contains("does not match")));
        let mut j = Job::new("g", "G", "o/g", 0);
        j.fetched(200, release_json(None, false).as_bytes());
        assert!(!j.head(200, Some(99)));
        let mut j = Job::new("g", "G", "o/g", 0);
        j.fetched(200, release_json(None, false).as_bytes());
        j.head(200, Some(3)); j.bytes(b"ab"); j.downloaded();
        assert_eq!(j.step, Step::Failed("The download ended early".into()));
        // No checksum at all: it installs, marked unchecked.
        let mut j = Job::new("g", "G", "o/g", 0);
        j.fetched(200, release_json(None, false).as_bytes());
        j.head(200, Some(3)); j.bytes(b"xyz"); j.downloaded();
        assert_eq!((j.step.clone(), j.checked), (Step::Unpack, Checked::Unchecked));
    }

    #[test]
    fn an_update_check_stops_when_the_tag_is_the_same() {
        let mut j = Job::update("g", "G", "o/g", "v1", 0);
        j.fetched(200, release_json(Some(ABC), false).as_bytes());
        assert_eq!((j.step.clone(), j.up_to_date, j.words()), (Step::Done, true, "Up to date (v1)".into()));
        let mut j = Job::update("g", "G", "o/g", "v0", 0);
        j.fetched(200, release_json(Some(ABC), false).as_bytes());
        assert_eq!(j.step, Step::File);
    }

    #[test]
    fn refuses_insecure_redirects_and_loops() {
        let mut j = Job::new("g", "G", "o/g", 0);
        assert!(!j.redirect("http://evil/x"));
        let mut j = Job::new("g", "G", "o/g", 0);
        for _ in 0..REDIRECTS_MAX { assert!(j.redirect("/again")); }
        assert!(!j.redirect("/again"));
        let mut j = Job::new("g", "G", "o/g", 0);
        j.fetched(404, br#"{"message":"Not Found"}"#);
        assert_eq!(j.step, Step::Failed("This project has no published release".into()));
    }
}
