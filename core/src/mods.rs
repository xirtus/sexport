// SPDX-License-Identifier: GPL-3.0-only
//! Mods: extra files a port loads from its mods folder (Zelda 64: Recompiled's
//! `.nrm` packs, Ship of Harkinian's `.otr`/`.o2r` archives, texture packs, ...).
//!
//! A mod comes from:
//! - **Thunderstore**, the community mod site with an open API (Zelda 64:
//!   Recompiled has its own community there). Its packages name their
//!   dependencies, which are grafted first.
//! - **GameBanana**, where the HarbourMasters ports' mods live (open API, no key).
//! - **Nexus Mods**, with the person's API key, which stays in Leeloo Multipass's
//!   keychain: Sexport asks the platform to send the request with the key filled
//!   in and never holds it. Free accounts paste the site's "Mod Manager Download"
//!   (`nxm://`) link, which carries a one-time key of its own.
//! - **GitHub**: any `owner/name`, from its newest release, checked by SHA-256 like
//!   a game when the release lists one.
//! - **An address**: any https link to a file, for everything else.
//!
//! Every mod's files are recorded in the library, so Sexport can switch a mod off
//! (each file gets `.off` added, which no port loads), back on, update it or prune it
//! without touching anything it didn't put there. Two mods may never own the same
//! file. Nothing here does I/O except through [`Disk`].
use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::disk::{self, Disk};
use crate::json::{self, Value};
use crate::library::{self, Checked, Game};
use crate::release::{Asset, Release};
use crate::unpack;

/// Where a port looks for mods and which files are mods to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Home {
    /// The port's Thunderstore community, if it has one.
    pub community: Option<&'static str>,
    /// The mods folder, relative to the game's folder.
    pub folder: &'static str,
    /// File endings the port loads as mods (lowercase, with the dot). Empty: every
    /// file of the mod, keeping its folders.
    pub kinds: &'static [&'static str],
    /// The port's game id on GameBanana, if it has a section there.
    pub gamebanana: Option<u64>,
}

/// Files a Thunderstore package carries for the site, never for the game.
const PACKAGE_FILES: [&str; 5] = ["manifest.json", "icon.png", "readme.md", "changelog.md", "license"];

/// Where `game` keeps its mods. Ports not listed take every file into `mods`.
// Guesses from each project's own documentation: Zelda64Recomp loads `.nrm` mods
// and `.rtz` texture packs from its mods folder; the HarbourMasters ports load
// `.otr`/`.o2r` archives from `mods`. On SexOS each port's data folder is its game
// folder (Crossdress maps it), so the folder is relative to that.
pub fn home(game: &str) -> Home {
    const N64RECOMP: &[&str] = &[".nrm", ".rtz"];
    const SHIP: &[&str] = &[".otr", ".o2r"];
    match game {
        "zelda64recomp" => Home { community: Some("zelda-64-recompiled"), folder: "mods", kinds: N64RECOMP, gamebanana: None },
        "cvlodrecomp" => Home { community: None, folder: "mods", kinds: N64RECOMP, gamebanana: None },
        // GameBanana's "Ship of Harkinian" section (game 16121): a guess from its
        // public pages, not checked against the API from here.
        "shipwright" => Home { community: None, folder: "mods", kinds: SHIP, gamebanana: Some(16121) },
        "2ship2harkinian" | "spaghettikart" | "starship" => Home { community: None, folder: "mods", kinds: SHIP, gamebanana: None },
        _ => Home { community: None, folder: "mods", kinds: &[], gamebanana: None },
    }
}

/// Where a mod came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// `community` and the package's `Owner-Name`.
    Thunderstore { community: String, package: String },
    /// GitHub `owner/name`, newest release.
    GitHub(String),
    /// A GameBanana mod, by number.
    GameBanana(u64),
    /// A Nexus Mods mod: the game's site name (`skyrimspecialedition`) and number.
    Nexus { domain: String, id: u64 },
    /// A plain https address of the file.
    Url(String),
}

impl Source {
    /// One line for the library: `thunderstore:community/Owner-Name`, `github:owner/name`, `url:https://…`.
    pub fn word(&self) -> String {
        match self {
            Source::Thunderstore { community, package } => alloc::format!("thunderstore:{community}/{package}"),
            Source::GitHub(repo) => alloc::format!("github:{repo}"),
            Source::GameBanana(id) => alloc::format!("gamebanana:{id}"),
            Source::Nexus { domain, id } => alloc::format!("nexus:{domain}/{id}"),
            Source::Url(u) => alloc::format!("url:{u}"),
        }
    }
    pub fn from_word(w: &str) -> Option<Source> {
        let (kind, rest) = w.split_once(':')?;
        match kind {
            "thunderstore" => { let (c, p) = rest.split_once('/')?; (!c.is_empty() && !p.is_empty()).then(|| Source::Thunderstore { community: c.into(), package: p.into() }) }
            "github" => crate::release::repo_of(rest).map(Source::GitHub),
            "gamebanana" => rest.parse().ok().filter(|n| *n > 0).map(Source::GameBanana),
            "nexus" => { let (d, n) = rest.split_once('/')?; is_domain(d).then_some(())?; Some(Source::Nexus { domain: d.into(), id: n.parse().ok().filter(|n| *n > 0)? }) }
            "url" if rest.starts_with("https://") => Some(Source::Url(rest.into())),
            _ => None,
        }
    }
    /// Where a person can read about it.
    pub fn page(&self) -> String {
        match self {
            Source::Thunderstore { community, package } => match package.split_once('-') {
                Some((owner, name)) => alloc::format!("https://thunderstore.io/c/{community}/p/{owner}/{name}/"),
                None => alloc::format!("https://thunderstore.io/c/{community}/"),
            },
            Source::GitHub(repo) => alloc::format!("https://github.com/{repo}"),
            Source::GameBanana(id) => alloc::format!("https://gamebanana.com/mods/{id}"),
            Source::Nexus { domain, id } => alloc::format!("https://www.nexusmods.com/{domain}/mods/{id}"),
            Source::Url(u) => u.clone(),
        }
    }
    /// The first address a job for it fetches (GitHub, GameBanana and Nexus Mods
    /// ask about the mod first; a package or an address downloads straight away).
    pub fn first_url(&self) -> Option<String> {
        match self {
            Source::GitHub(repo) => Some(crate::release::latest_url(repo)),
            Source::GameBanana(id) => Some(gamebanana_mod_url(*id)),
            Source::Nexus { domain, id } => Some(nexus_files_url(domain, *id)),
            Source::Thunderstore { .. } | Source::Url(_) => None,
        }
    }
    pub fn site(&self) -> &'static str {
        match self { Source::Thunderstore { .. } => "Thunderstore", Source::GitHub(_) => "GitHub", Source::GameBanana(_) => "GameBanana", Source::Nexus { .. } => "Nexus Mods", Source::Url(_) => "Web address" }
    }
}

/// A mod grafted into a game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mod {
    pub game: String,
    /// Unique within the game, folder-safe: `Owner-Name`, `owner-name`, a file's stem.
    pub key: String,
    pub title: String,
    pub version: String,
    pub source: Source,
    /// The files it put down, relative to the game's mods folder, without `.off`.
    pub files: Vec<String>,
    pub enabled: bool,
    pub sha256: String,
    pub checked: Checked,
    pub size: u64,
    pub added_ms: u64,
    /// Keys of the mods it needs (Thunderstore dependencies), for prune warnings.
    pub needs: Vec<String>,
}

impl Mod {
    /// A file's path on disk as it is now (switched off files end in `.off`).
    pub fn path_of(&self, home: &Home, game: &Game, file: &str) -> String {
        let p = disk::join(&disk::join(&game.folder(), home.folder), file);
        if self.enabled { p } else { alloc::format!("{p}.off") }
    }
}

/// A key is a folder-safe name: letters, digits, `-`, `_`, at most 64.
pub fn is_key(k: &str) -> bool { !k.is_empty() && k.len() <= 64 && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') }

/// A key for a source: the package name, the repository, or the file's stem.
pub fn key_for(source: &Source) -> String {
    let raw: String = match source {
        Source::Thunderstore { package, .. } => package.clone(),
        Source::GitHub(repo) => repo.replace('/', "-"),
        Source::GameBanana(id) => alloc::format!("gamebanana-{id}"),
        Source::Nexus { domain, id } => alloc::format!("nexus-{domain}-{id}"),
        Source::Url(u) => {
            let last = u.split(['?', '#']).next().unwrap_or("").trim_end_matches('/').rsplit('/').next().unwrap_or("");
            last.split('.').next().unwrap_or("").into()
        }
    };
    let k: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(64).collect();
    if k.is_empty() { "mod".into() } else { k }
}

fn clean(v: &str) -> String { v.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect() }

/// A file name is safe to record: relative, no climbing, no `|` (the list separator).
fn safe_file(f: &str) -> bool { !f.is_empty() && !f.starts_with('/') && !f.contains('|') && !f.contains('\\') && !f.split('/').any(|p| p.is_empty() || p == "." || p == "..") }

/// The `[mod]` sections of the library text.
pub fn to_text(mods: &[Mod]) -> String {
    let mut s = String::new();
    for m in mods {
        s.push_str("\n[mod]\n");
        let lines: [(&str, String); 12] = [
            ("game", m.game.clone()), ("key", m.key.clone()), ("title", m.title.clone()), ("version", m.version.clone()), ("source", m.source.word()),
            ("files", m.files.join("|")), ("enabled", (m.enabled as u8).to_string()), ("sha256", m.sha256.clone()), ("checked", m.checked.word().into()),
            ("size", m.size.to_string()), ("added", m.added_ms.to_string()), ("needs", m.needs.join("|")),
        ];
        for (k, v) in lines { s.push_str(k); s.push('='); s.push_str(&clean(&v)); s.push('\n'); }
    }
    s
}

/// Reads the `[mod]` sections back, leaving out damaged ones.
pub fn parse(text: &str) -> Vec<Mod> {
    let mut out = Vec::new();
    let mut cur: Option<(Mod, bool)> = None;
    let blank = || Mod { game: String::new(), key: String::new(), title: String::new(), version: String::new(), source: Source::Url(String::new()), files: Vec::new(),
        enabled: true, sha256: String::new(), checked: Checked::Unchecked, size: 0, added_ms: 0, needs: Vec::new() };
    let finish = |c: Option<(Mod, bool)>, out: &mut Vec<Mod>| if let Some((m, true)) = c { out.push(m) };
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            finish(cur.take(), &mut out);
            if line == "[mod]" { cur = Some((blank(), false)); }
            continue;
        }
        let (Some((m, has_source)), Some((k, v))) = (cur.as_mut(), line.split_once('=')) else { continue };
        let list = || v.split('|').filter(|f| !f.is_empty()).map(String::from).collect::<Vec<_>>();
        match k {
            "game" => m.game = v.into(), "key" => m.key = v.into(), "title" => m.title = v.into(), "version" => m.version = v.into(),
            "source" => if let Some(s) = Source::from_word(v) { m.source = s; *has_source = true; },
            "files" => m.files = list(), "enabled" => m.enabled = v != "0", "sha256" => m.sha256 = v.into(),
            "checked" => m.checked = Checked::from_word(v), "size" => m.size = v.parse().unwrap_or(0), "added" => m.added_ms = v.parse().unwrap_or(0),
            "needs" => m.needs = list(),
            _ => {}
        }
    }
    finish(cur, &mut out);
    out.retain(|m| is_key(&m.game) && is_key(&m.key) && m.files.iter().all(|f| safe_file(f)));
    // One entry per (game, key): the last one wins.
    let mut seen = BTreeSet::new();
    let mut kept: Vec<Mod> = out.into_iter().rev().filter(|m| seen.insert((m.game.clone(), m.key.clone()))).collect();
    kept.reverse();
    kept
}

/// A Nexus Mods game name: lowercase letters and digits.
fn is_domain(d: &str) -> bool { !d.is_empty() && d.len() <= 64 && d.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) }

// ---- Links ------------------------------------------------------------------

/// What a pasted link names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Source(Source),
    /// Nexus Mods' "Mod Manager Download": one file, with a key good for a while.
    Nxm { domain: String, id: u64, file: u64, key: String, expires: u64 },
}

/// Reads whatever the person pasted: a Thunderstore, GameBanana, Nexus Mods or
/// GitHub page, an `nxm://` link, `owner/name`, or any https address of a file.
pub fn parse_link(text: &str) -> Option<Link> {
    let t = text.trim();
    if t.contains(char::is_whitespace) || t.is_empty() { return None; }
    if let Some(rest) = t.strip_prefix("nxm://") {
        let (path, query) = rest.split_once('?')?;
        let p: Vec<&str> = path.split('/').collect();
        let [domain, "mods", id, "files", file] = p.as_slice() else { return None };
        let q = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(k).and_then(|v| v.strip_prefix('=')));
        let key = q("key")?;
        if !is_domain(domain) || key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') { return None; }
        return Some(Link::Nxm { domain: (*domain).into(), id: id.parse().ok()?, file: file.parse().ok()?, key: key.into(), expires: q("expires")?.parse().ok()? });
    }
    let bare = t.strip_prefix("https://").or_else(|| t.strip_prefix("http://")).unwrap_or(t);
    let bare = bare.strip_prefix("www.").unwrap_or(bare);
    let num = |s: &str| s.split(['/', '?', '#']).next().and_then(|n| n.parse::<u64>().ok()).filter(|n| *n > 0);
    if let Some(rest) = bare.strip_prefix("gamebanana.com/mods/") { return num(rest).map(|n| Link::Source(Source::GameBanana(n))); }
    if let Some(rest) = bare.strip_prefix("nexusmods.com/") {
        let mut p = rest.split('/');
        let (domain, mods, id) = (p.next()?, p.next()?, p.next()?);
        return (mods == "mods" && is_domain(domain)).then(|| num(id)).flatten().map(|id| Link::Source(Source::Nexus { domain: domain.into(), id }));
    }
    if let Some(rest) = bare.strip_prefix("thunderstore.io/c/") {
        let p: Vec<&str> = rest.split(['?', '#']).next()?.trim_end_matches('/').split('/').collect();
        let [community, "p", owner, name, ..] = p.as_slice() else { return None };
        let package = alloc::format!("{owner}-{name}");
        return is_key(&package).then(|| Link::Source(Source::Thunderstore { community: (*community).into(), package }));
    }
    if bare.starts_with("github.com/") || !t.contains("://") {
        // A release file's own address downloads that file; a project page means its newest release.
        if bare.contains("/releases/download/") { return t.starts_with("https://").then(|| Link::Source(Source::Url(t.into()))); }
        return crate::release::repo_of(bare).map(|r| Link::Source(Source::GitHub(r)));
    }
    t.starts_with("https://").then(|| Link::Source(Source::Url(t.into())))
}

pub use crate::net::{Form, Secret};

/// The person's Nexus Mods API key.
pub fn nexus_key() -> Secret { Secret { item: "nexusmods.com".into(), header: "apikey", form: Form::Plain } }

// ---- GameBanana -------------------------------------------------------------

/// A game's newest mods on GameBanana (50).
pub fn gamebanana_list_url(game: u64) -> String { alloc::format!("https://gamebanana.com/apiv11/Mod/Index?_nPage=1&_nPerpage=50&_aFilters%5BGeneric_Game%5D={game}") }
/// One mod with its files.
pub fn gamebanana_mod_url(id: u64) -> String { alloc::format!("https://gamebanana.com/apiv11/Mod/{id}?_csvProperties=_idRow,_sName,_sVersion,_aFiles,_aSubmitter,_tsDateModified") }

/// A file of a GameBanana or Nexus Mods mod.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File { pub id: u64, pub name: String, pub size: u64, pub url: String, pub added: u64, pub version: String, pub main: bool }

fn civil_date(ts: u64) -> String {
    let (y, m, d) = library::civil((ts / 86_400) as i64);
    alloc::format!("{y:04}-{m:02}-{d:02}")
}

/// A game's mods from GameBanana's index, as packages.
pub fn parse_gamebanana_list(text: &str) -> Result<Vec<Package>, &'static str> {
    let v = json::parse(text).map_err(|_| "GameBanana's reply isn't a mod list")?;
    let recs = v.get("_aRecords").map(Value::arr).ok_or("GameBanana's reply isn't a mod list")?;
    Ok(recs.iter().filter_map(|r| {
        let id = r.get("_idRow").and_then(Value::u64)?;
        if r.get("_bIsObsolete").and_then(Value::bool) == Some(true) || r.get("_bHasContentRatings").and_then(Value::bool) == Some(true) { return None; }
        let name = r.text("_sName");
        if name.is_empty() { return None; }
        Some(Package {
            full_name: alloc::format!("gamebanana-{id}"), owner: r.get("_aSubmitter").map_or("", |s| s.text("_sName")).into(), name: name.into(),
            version: r.text("_sVersion").into(), description: String::new(), download_url: String::new(), size: 0, deps: Vec::new(),
            downloads: r.get("_nViewCount").and_then(Value::u64).unwrap_or(0), rating: r.get("_nLikeCount").and_then(Value::u64).unwrap_or(0),
            categories: Vec::new(), updated: r.get("_tsDateModified").and_then(Value::u64).map(civil_date).unwrap_or_default(), icon: String::new(), pinned: false,
            source: Source::GameBanana(id),
        })
    }).collect())
}

/// A GameBanana mod's name, version and files (files with programs in them are left out).
pub fn parse_gamebanana_mod(text: &str) -> Result<(String, String, Vec<File>), &'static str> {
    let v = json::parse(text).map_err(|_| "GameBanana's reply isn't a mod")?;
    if !v.text("_sErrorCode").is_empty() { return Err("GameBanana has no such mod"); }
    let files = v.get("_aFiles").map(Value::arr).unwrap_or(&[]).iter().filter_map(|f| {
        let url = f.text("_sDownloadUrl");
        if !url.starts_with("https://") || f.get("_bContainsExe").and_then(Value::bool) == Some(true) { return None; }
        Some(File { id: f.get("_idRow").and_then(Value::u64).unwrap_or(0), name: f.text("_sFile").into(), size: f.get("_nFilesize").and_then(Value::u64).unwrap_or(0),
            url: url.into(), added: f.get("_tsDateAdded").and_then(Value::u64).unwrap_or(0), version: f.text("_sVersion").into(), main: false })
    }).collect();
    Ok((v.text("_sName").into(), v.text("_sVersion").into(), files))
}

// ---- Nexus Mods -------------------------------------------------------------

pub fn nexus_files_url(domain: &str, id: u64) -> String { alloc::format!("https://api.nexusmods.com/v1/games/{domain}/mods/{id}/files.json") }
/// The download address of a file; an `nxm://` link's key and expiry go along.
pub fn nexus_link_url(domain: &str, id: u64, file: u64, nxm: Option<(&str, u64)>) -> String {
    let base = alloc::format!("https://api.nexusmods.com/v1/games/{domain}/mods/{id}/files/{file}/download_link.json");
    match nxm { Some((key, expires)) => alloc::format!("{base}?key={key}&expires={expires}"), None => base }
}

/// A Nexus Mods mod's files; old and removed versions are left out.
pub fn parse_nexus_files(text: &str) -> Result<Vec<File>, &'static str> {
    let v = json::parse(text).map_err(|_| "Nexus Mods' reply isn't a file list")?;
    let list = v.get("files").map(Value::arr).ok_or("Nexus Mods' reply isn't a file list")?;
    Ok(list.iter().filter_map(|f| {
        let cat = f.text("category_name");
        if matches!(cat, "OLD_VERSION" | "ARCHIVED" | "DELETED") { return None; }
        let size = f.get("size_in_bytes").and_then(Value::u64).or_else(|| f.get("size_kb").and_then(Value::u64).map(|k| k * 1024)).unwrap_or(0);
        Some(File { id: f.get("file_id").and_then(Value::u64)?, name: f.text("file_name").into(), size, url: String::new(),
            added: f.get("uploaded_timestamp").and_then(Value::u64).unwrap_or(0), version: f.text("version").into(),
            main: f.get("is_primary").and_then(Value::bool) == Some(true) || cat == "MAIN" })
    }).collect())
}

/// The first download address of Nexus Mods' answer.
pub fn parse_nexus_link(text: &str) -> Option<String> {
    let v = json::parse(text).ok()?;
    v.arr().iter().map(|l| l.text("URI")).find(|u| u.starts_with("https://")).map(String::from)
}

/// The file to graft: main files first, newest first, among those this game can use.
pub fn pick_file<'a>(files: &'a [File], home: &Home) -> Option<&'a File> {
    let usable = |f: &&File| { let n = f.name.to_ascii_lowercase(); home.kinds.is_empty() || is_archive_name(&n) || home.kinds.iter().any(|k| n.ends_with(k)) };
    let mut v: Vec<&File> = files.iter().filter(usable).collect();
    v.sort_by(|a, b| b.main.cmp(&a.main).then(b.added.cmp(&a.added)));
    v.into_iter().next()
}

/// A site that lists a game's mods.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Site { Thunderstore(String), GameBanana(u64) }

impl Site {
    pub fn word(&self) -> &'static str { match self { Site::Thunderstore(_) => "thunderstore", Site::GameBanana(_) => "gamebanana" } }
    pub fn name(&self) -> &'static str { match self { Site::Thunderstore(_) => "Thunderstore", Site::GameBanana(_) => "GameBanana" } }
    pub fn list_url(&self) -> String { match self { Site::Thunderstore(c) => thunderstore_list_url(c), Site::GameBanana(g) => gamebanana_list_url(*g) } }
    pub fn parse(&self, text: &str) -> Result<Vec<Package>, &'static str> {
        match self { Site::Thunderstore(c) => parse_packages(c, text), Site::GameBanana(_) => parse_gamebanana_list(text) }
    }
    /// The page people browse.
    pub fn page(&self) -> String { match self { Site::Thunderstore(c) => alloc::format!("thunderstore.io/c/{c}"), Site::GameBanana(g) => alloc::format!("gamebanana.com/games/{g}") } }
}

/// The sites that list `game`'s mods.
pub fn sites(game: &str) -> Vec<Site> {
    let h = home(game);
    h.community.map(|c| Site::Thunderstore(c.into())).into_iter().chain(h.gamebanana.map(Site::GameBanana)).collect()
}

// ---- Thunderstore ----------------------------------------------------------

/// The API address of every package in a community.
pub fn thunderstore_list_url(community: &str) -> String { alloc::format!("https://thunderstore.io/c/{community}/api/v1/package/") }

/// The most a community's package list may be (they carry every version).
pub const LIST_MAX: usize = 32 << 20;

/// A package on Thunderstore, with its newest version.
#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    /// `Owner-Name`.
    pub full_name: String,
    pub owner: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub download_url: String,
    pub size: u64,
    /// `Owner-Name` of each package it needs (versions dropped).
    pub deps: Vec<String>,
    pub downloads: u64,
    pub rating: u64,
    pub categories: Vec<String>,
    pub updated: String,
    pub icon: String,
    pub pinned: bool,
    /// Where it grafts from.
    pub source: Source,
}

impl Package {
    pub fn title(&self) -> String { self.name.replace('_', " ") }
}

/// `Owner-Name` from `Owner-Name-1.2.3`.
pub fn strip_version(dep: &str) -> &str {
    match dep.rsplit_once('-') { Some((head, v)) if v.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) => head, _ => dep }
}

/// The packages of a community list, most downloaded first. Deprecated packages and
/// ones marked as adult content are left out.
pub fn parse_packages(community: &str, text: &str) -> Result<Vec<Package>, &'static str> {
    let v = json::parse(text).map_err(|_| "Thunderstore's reply isn't a package list")?;
    let Value::Arr(items) = v else { return Err("Thunderstore's reply isn't a package list") };
    let mut out: Vec<Package> = items.iter().filter_map(|p| {
        if p.get("is_deprecated").and_then(Value::bool) == Some(true) || p.get("has_nsfw_content").and_then(Value::bool) == Some(true) { return None; }
        let versions = p.get("versions").map(Value::arr).unwrap_or(&[]);
        let newest = versions.iter().find(|v| v.get("is_active").and_then(Value::bool) != Some(false))?;
        let url = newest.text("download_url");
        let full_name = p.text("full_name");
        if !url.starts_with("https://") || !is_key(full_name) { return None; }
        let downloads = versions.iter().filter_map(|v| v.get("downloads").and_then(Value::u64)).sum();
        Some(Package {
            full_name: full_name.into(), owner: p.text("owner").into(), name: p.text("name").into(), version: newest.text("version_number").into(),
            description: newest.text("description").into(), download_url: url.into(), size: newest.get("file_size").and_then(Value::u64).unwrap_or(0),
            deps: newest.get("dependencies").map(Value::arr).unwrap_or(&[]).iter().filter_map(Value::str).map(|d| strip_version(d).to_string()).collect(),
            downloads, rating: p.get("rating_score").and_then(Value::u64).unwrap_or(0),
            categories: p.get("categories").map(Value::arr).unwrap_or(&[]).iter().filter_map(Value::str).map(String::from).collect(),
            updated: p.text("date_updated").chars().take(10).collect(), icon: newest.text("icon").into(),
            pinned: p.get("is_pinned").and_then(Value::bool) == Some(true),
            source: Source::Thunderstore { community: community.into(), package: full_name.into() },
        })
    }).collect();
    out.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.downloads.cmp(&a.downloads)));
    Ok(out)
}

/// The packages to graft for `want`, dependencies first, leaving out those already
/// grafted (`have`) and loader packages the port doesn't use. Unknown dependencies are
/// returned in the second list so the person can be told.
pub fn with_deps<'a>(list: &'a [Package], want: &str, have: &dyn Fn(&str) -> bool) -> (Vec<&'a Package>, Vec<String>) {
    let mut order = Vec::new();
    let mut missing = Vec::new();
    let mut seen = BTreeSet::new();
    fn visit<'a>(list: &'a [Package], name: &str, have: &dyn Fn(&str) -> bool, seen: &mut BTreeSet<String>, order: &mut Vec<&'a Package>, missing: &mut Vec<String>, depth: usize) {
        if depth > 32 || !seen.insert(name.to_string()) { return; }
        match list.iter().find(|p| p.full_name == name) {
            Some(p) => {
                for d in &p.deps { visit(list, d, have, seen, order, missing, depth + 1); }
                if depth == 0 || !have(&p.full_name) { order.push(p); }
            }
            None if !have(name) => missing.push(name.into()),
            None => {}
        }
    }
    visit(list, want, have, &mut seen, &mut order, &mut missing, 0);
    (order, missing)
}

/// Packages whose name, owner or description holds `q` (lowercase).
pub fn search<'a>(list: &'a [Package], q: &str) -> Vec<&'a Package> {
    list.iter().filter(|p| q.is_empty() || p.full_name.to_lowercase().contains(q) || p.description.to_lowercase().contains(q) || p.categories.iter().any(|c| c.to_lowercase() == q)).collect()
}

// ---- GitHub releases --------------------------------------------------------

/// The release file that is the mod: one the port loads directly, else an archive.
/// Sources, checksums and signatures are never picked.
pub fn pick_asset(r: &Release, home: &Home) -> Option<usize> {
    let lower = |a: &Asset| a.name.to_ascii_lowercase();
    if let Some(i) = r.assets.iter().position(|a| home.kinds.iter().any(|k| lower(a).ends_with(k))) { return Some(i); }
    const ARCHIVES: [&str; 7] = [".zip", ".7z", ".tar.gz", ".tgz", ".tar.xz", ".tar.zst", ".tar"];
    r.assets.iter().position(|a| ARCHIVES.iter().any(|k| lower(a).ends_with(k)) && !lower(a).contains("source"))
}

// ---- Putting files down ------------------------------------------------------

/// What [`install`] put down.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Installed { pub files: Vec<String>, pub bytes: u64 }

fn is_archive_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [".zip", ".7z", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.zst", ".tar"].iter().any(|k| n.ends_with(k))
}

/// Puts the downloaded mod at `path` (its file name `name`) into `game`'s mods folder.
/// `others` are the files other mods of this game already own: a clash refuses the
/// mod. The previous version's files (`replacing`) are removed first, so an update
/// leaves nothing stale behind.
pub fn install(d: &mut dyn Disk, path: &str, name: &str, game: &Game, home: &Home, key: &str, others: &BTreeSet<String>, replacing: Option<&Mod>) -> Result<Installed, String> {
    let folder = disk::join(&game.folder(), home.folder);
    let wanted = |rel: &str| -> bool {
        let low = rel.to_ascii_lowercase();
        if home.kinds.is_empty() { !PACKAGE_FILES.contains(&low.as_str()) } else { home.kinds.iter().any(|k| low.ends_with(k)) }
    };
    // Where each file comes from and where it goes, relative to the mods folder.
    let stage = disk::join(library::DOWNLOADS, &alloc::format!("{}-{key}.stage", game.id));
    let _ = disk::remove_tree(d, &stage);
    let mut moves: Vec<(String, String, u64)> = Vec::new();
    if is_archive_name(name) {
        unpack::unpack(d, path, name, &stage, &mut |_, _| true)?;
        for (rel, size) in disk::walk(d, &stage) {
            if !wanted(&rel) { continue; }
            // A port that loads by file ending finds its mods at the folder's top.
            let to = if home.kinds.is_empty() { rel.clone() } else { rel.rsplit('/').next().unwrap_or(&rel).to_string() };
            moves.push((disk::join(&stage, &rel), to, size));
        }
    } else {
        let base = name.rsplit('/').next().unwrap_or(name);
        if !home.kinds.is_empty() && !wanted(base) { return Err(alloc::format!("{base} isn't a kind of file this game loads as a mod ({})", home.kinds.join(", "))); }
        moves.push((path.into(), base.into(), d.size(path).unwrap_or(0)));
    }
    let kept = alloc::format!("{stage}.old");
    let fail = |d: &mut dyn Disk, e: String| { let _ = disk::remove_tree(d, &stage); let _ = disk::remove_tree(d, &kept); Err(e) };
    if moves.is_empty() {
        let what = if home.kinds.is_empty() { "no files".into() } else { alloc::format!("no {} files", home.kinds.join(" or ")) };
        return fail(d, alloc::format!("The mod has {what} in it"));
    }
    let mut names = BTreeSet::new();
    for (_, to, _) in &moves {
        if !safe_file(to) { return fail(d, alloc::format!("The mod has a file with a name that can't be used: {to}")); }
        if !names.insert(to.clone()) { return fail(d, alloc::format!("The mod has two files named {to}")); }
        // A switched-off file keeps its name with `.off`: both spellings are taken.
        let clash = others.contains(to) || others.contains(&alloc::format!("{to}.off")) || to.strip_suffix(".off").is_some_and(|b| others.contains(b));
        if clash { return fail(d, alloc::format!("Another mod already has {to}: switch that one off or prune it first")); }
    }
    // The previous version steps aside (not deleted) until the new one is all in place.
    let mut aside: Vec<(String, String)> = Vec::new();
    let _ = disk::remove_tree(d, &kept);
    if let Some(old) = replacing {
        for (i, f) in old.files.iter().enumerate() {
            let live = old.path_of(home, game, f);
            if d.size(&live).is_none() { continue; }
            let to = disk::join(&kept, &alloc::format!("{i}"));
            let moved = disk::mkdirs(d, &kept).and_then(|_| d.rename(&live, &to));
            if let Err(e) = moved { put_back(d, &aside, &[]); return fail(d, e); }
            aside.push((to, live));
        }
    }
    let mut out = Installed::default();
    let mut placed: Vec<String> = Vec::new();
    for (from, to, size) in moves {
        let dest = disk::join(&folder, &to);
        let r = disk::mkdirs(d, disk::parent(&dest)).and_then(|_| { if d.size(&dest).is_some() { d.remove(&dest)?; } d.rename(&from, &dest) });
        if let Err(e) = r { put_back(d, &aside, &placed); return fail(d, e); }
        placed.push(dest);
        out.files.push(to);
        out.bytes += size;
    }
    let _ = disk::remove_tree(d, &stage);
    let _ = disk::remove_tree(d, &kept);
    Ok(out)
}

/// Undoes a failed install: the new files go, the previous version's come back.
fn put_back(d: &mut dyn Disk, aside: &[(String, String)], placed: &[String]) {
    for p in placed { let _ = d.remove(p); }
    for (from, to) in aside { let _ = d.rename(from, to); }
}

/// Switches a mod on or off by renaming its files. Stops at the first file that
/// can't be renamed and puts back the ones already done.
pub fn set_enabled(d: &mut dyn Disk, m: &mut Mod, home: &Home, game: &Game, on: bool) -> Result<(), String> {
    if m.enabled == on { return Ok(()); }
    let folder = disk::join(&game.folder(), home.folder);
    let (from_sfx, to_sfx) = if on { (".off", "") } else { ("", ".off") };
    let mut done: Vec<&String> = Vec::new();
    for f in &m.files {
        let p = disk::join(&folder, f);
        let (a, b) = (alloc::format!("{p}{from_sfx}"), alloc::format!("{p}{to_sfx}"));
        if d.size(&a).is_none() { continue; }
        if let Err(e) = d.rename(&a, &b) {
            for g in done { let p = disk::join(&folder, g); let _ = d.rename(&alloc::format!("{p}{to_sfx}"), &alloc::format!("{p}{from_sfx}")); }
            return Err(e);
        }
        done.push(f);
    }
    m.enabled = on;
    Ok(())
}

/// Removes a mod's files (whichever state they are in).
pub fn prune(d: &mut dyn Disk, m: &Mod, home: &Home, game: &Game) {
    let folder = disk::join(&game.folder(), home.folder);
    for f in &m.files {
        let p = disk::join(&folder, f);
        let _ = d.remove(&p);
        let _ = d.remove(&alloc::format!("{p}.off"));
    }
}

/// `key` if no other mod of `game` from another source has it, else `key-2`, `key-3`…
/// (two address mods both named `mod.zip`, or `a-b/c` and `a/b-c` on GitHub).
pub fn free_key(mods: &[Mod], game: &str, key: &str, source: &Source) -> String { free_key_with(mods, game, key, source, &|_| false) }

/// [`free_key`], also skipping keys `taken` says are spoken for (a download still running
/// for another source). Numbered keys stay within [`is_key`]'s 64 characters.
pub fn free_key_with(mods: &[Mod], game: &str, key: &str, source: &Source, taken: &dyn Fn(&str) -> bool) -> String {
    // A source grafted before keeps its key, numbered or not.
    if let Some(m) = mods.iter().find(|m| m.game == game && &m.source == source) { return m.key.clone(); }
    let free = |k: &str| !taken(k) && !mods.iter().any(|m| m.game == game && m.key == k);
    if free(key) { return key.into(); }
    (2u32..).map(|n| {
        let tail = alloc::format!("-{n}");
        let mut base: String = key.chars().take(64 - tail.len()).collect();
        base.push_str(&tail);
        base
    }).find(|k| free(k)).unwrap_or_default()
}

/// Files the other mods of `game` own (all but `except`).
pub fn owned(mods: &[Mod], game: &str, except: &str) -> BTreeSet<String> {
    mods.iter().filter(|m| m.game == game && m.key != except).flat_map(|m| m.files.iter().cloned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::MemDisk;
    use sex_archive::{ArchiveBuilder, OutputFormat};

    fn zelda() -> Game {
        let mut g = Game::system(crate::catalog::find("driftspark").unwrap());
        g.id = "zelda64recomp".into(); g.checked = Checked::GitHub;
        g
    }

    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut b = ArchiveBuilder::new(OutputFormat::Zip);
        for (n, data) in files { b.add_file(n, data.len() as u64, 0, *data).unwrap(); }
        let mut out = Vec::new();
        b.write(&mut out, &mut sex_archive::no_progress).unwrap();
        out
    }

    /// A disk whose renames onto a path with `boom` in it fail.
    struct Boom(MemDisk);
    impl Disk for Boom {
        fn read_at(&mut self, p: &str, o: u64, b: &mut [u8]) -> Result<usize, String> { self.0.read_at(p, o, b) }
        fn write_at(&mut self, p: &str, o: u64, b: &[u8]) -> Result<(), String> { self.0.write_at(p, o, b) }
        fn create(&mut self, p: &str) -> Result<(), String> { self.0.create(p) }
        fn mkdir(&mut self, p: &str) -> Result<(), String> { self.0.mkdir(p) }
        fn remove(&mut self, p: &str) -> Result<(), String> { self.0.remove(p) }
        fn rename(&mut self, a: &str, b: &str) -> Result<(), String> { if b.contains("boom") { Err("disk said no".into()) } else { self.0.rename(a, b) } }
        fn list(&mut self, p: &str) -> Result<Vec<crate::disk::Item>, String> { self.0.list(p) }
        fn size(&mut self, p: &str) -> Option<u64> { self.0.size(p) }
    }

    fn a_mod(key: &str, source: Source, files: &[&str], enabled: bool) -> Mod {
        Mod { game: "zelda64recomp".into(), key: key.into(), title: key.into(), version: "1".into(), source, files: files.iter().map(|f| f.to_string()).collect(),
            enabled, sha256: String::new(), checked: Checked::Unchecked, size: 0, added_ms: 0, needs: Vec::new() }
    }

    #[test]
    fn same_named_mods_from_other_sources_get_their_own_keys() {
        let a = Source::Url("https://a.example/mod.zip".into());
        let b = Source::Url("https://b.example/mod.zip".into());
        let mods = alloc::vec![a_mod("mod", a.clone(), &["x.nrm"], true)];
        assert_eq!(key_for(&b), "mod");
        assert_eq!(free_key(&mods, "zelda64recomp", "mod", &b), "mod-2");
        assert_eq!(free_key(&mods, "zelda64recomp", "mod", &a), "mod", "an update keeps its key");
        let mut more = mods.clone();
        more.push(a_mod("mod-2", b.clone(), &["y.nrm"], true));
        assert_eq!(free_key(&more, "zelda64recomp", "mod", &b), "mod-2");
        assert_eq!(free_key(&more, "otherGame", "mod", &b), "mod");
    }

    #[test]
    fn numbered_keys_stay_valid_and_running_downloads_count_as_taken() {
        let long: String = core::iter::repeat('k').take(64).collect();
        let a = Source::GitHub(alloc::format!("o/{long}"));
        let b = Source::Url(alloc::format!("https://b.example/{long}.zip"));
        let mods = alloc::vec![a_mod(&long, a, &["x.nrm"], true)];
        let k = free_key(&mods, "zelda64recomp", &long, &b);
        assert!(is_key(&k) && k.ends_with("-2") && k.len() == 64, "{k}");
        let c = Source::Url("https://c.example/mod.zip".into());
        assert_eq!(free_key_with(&[], "zelda64recomp", "mod", &c, &|k| k == "mod"), "mod-2");
    }

    #[test]
    fn mod_jobs_for_same_named_sources_get_their_own_ids() {
        let a = Source::GitHub("a-b/c".into());
        let b = Source::GitHub("a/b-c".into());
        let mods = alloc::vec![a_mod("a-b-c", a.clone(), &["x.nrm"], true), a_mod("a-b-c-2", b.clone(), &["y.nrm"], true)];
        let mut ja = crate::job::Job::mod_source("zelda64recomp", &a, 0);
        let mut jb = crate::job::Job::mod_source("zelda64recomp", &b, 0);
        assert_eq!(ja.id, jb.id, "before rekey both derive the same id");
        ja.rekey(&mods, &|_| false);
        jb.rekey(&mods, &|_| false);
        assert_eq!(ja.id, crate::job::mod_job_id("zelda64recomp", "a-b-c"));
        assert_eq!(jb.id, crate::job::mod_job_id("zelda64recomp", "a-b-c-2"));
    }

    #[test]
    fn a_failed_update_keeps_the_old_version_and_off_names_are_taken() {
        let g = zelda();
        let h = home(&g.id);
        let mut d = Boom(MemDisk::new());
        let folder = crate::disk::join(&g.folder(), h.folder);
        crate::disk::mkdirs(&mut d, &folder).unwrap();
        crate::disk::mkdirs(&mut d, library::DOWNLOADS).unwrap();
        crate::disk::write_all(&mut d, &crate::disk::join(&folder, "a.nrm"), b"OLD").unwrap();
        let old = a_mod("m", Source::GitHub("o/m".into()), &["a.nrm"], true);
        let part = "/data/sexport/downloads/m.part";
        crate::disk::write_all(&mut d, part, &zip(&[("a.nrm", b"NEW"), ("boom.nrm", b"B")])).unwrap();
        let r = install(&mut d, part, "m.zip", &g, &h, "m", &BTreeSet::new(), Some(&old));
        assert!(r.is_err());
        assert_eq!(crate::disk::read_all(&mut d, &crate::disk::join(&folder, "a.nrm"), 64).unwrap(), b"OLD");
        assert!(d.size(&crate::disk::join(&folder, "boom.nrm")).is_none());
        // Another mod's switched-off file still owns its name.
        let others: BTreeSet<String> = ["c.nrm.off".to_string()].into_iter().collect();
        crate::disk::write_all(&mut d, part, &zip(&[("c.nrm", b"C")])).unwrap();
        let e = install(&mut d, part, "n.zip", &g, &h, "n", &others, None).unwrap_err();
        assert!(e.contains("Another mod already has c.nrm"), "{e}");
    }

    const LIST: &str = r#"[
      {"name":"Audio_API","full_name":"MAA-Audio_API","owner":"MAA","is_pinned":false,"is_deprecated":false,"has_nsfw_content":false,"rating_score":9,"date_updated":"2026-03-01T00:00:00Z","categories":["Libraries"],
       "versions":[{"version_number":"1.2.0","description":"Sound for other mods","download_url":"https://thunderstore.io/package/download/MAA/Audio_API/1.2.0/","dependencies":[],"downloads":500,"file_size":1000,"is_active":true,"icon":"https://x/i.png"},
                   {"version_number":"1.1.0","description":"old","download_url":"https://thunderstore.io/package/download/MAA/Audio_API/1.1.0/","dependencies":[],"downloads":300,"file_size":900,"is_active":true}]},
      {"name":"Jackie_Mod","full_name":"Big-Jackie_Mod","owner":"Big","is_pinned":false,"is_deprecated":false,"has_nsfw_content":false,"rating_score":3,"date_updated":"2026-04-01T00:00:00Z","categories":["Mods"],
       "versions":[{"version_number":"1.0.6","description":"A friend","download_url":"https://thunderstore.io/package/download/Big/Jackie_Mod/1.0.6/","dependencies":["MAA-Audio_API-1.1.0","Gone-Thing-2.0.0"],"downloads":100,"file_size":2000,"is_active":true}]},
      {"name":"Old","full_name":"X-Old","owner":"X","is_deprecated":true,"has_nsfw_content":false,"versions":[{"version_number":"1.0.0","download_url":"https://t/x","dependencies":[]}]},
      {"name":"Hot","full_name":"X-Hot","owner":"X","is_deprecated":false,"has_nsfw_content":true,"versions":[{"version_number":"1.0.0","download_url":"https://t/x","dependencies":[]}]}
    ]"#;

    #[test]
    fn thunderstore_list_reads_and_orders_dependencies() {
        let list = parse_packages("zelda-64-recompiled", LIST).unwrap();
        assert_eq!(list.iter().map(|p| p.full_name.as_str()).collect::<Vec<_>>(), ["MAA-Audio_API", "Big-Jackie_Mod"]);
        assert_eq!(list[0].downloads, 800);
        assert_eq!(list[0].version, "1.2.0");
        assert_eq!(list[1].deps, ["MAA-Audio_API", "Gone-Thing"]);
        let (order, missing) = with_deps(&list, "Big-Jackie_Mod", &|_| false);
        assert_eq!(order.iter().map(|p| p.full_name.as_str()).collect::<Vec<_>>(), ["MAA-Audio_API", "Big-Jackie_Mod"]);
        assert_eq!(missing, ["Gone-Thing"]);
        let (order, _) = with_deps(&list, "Big-Jackie_Mod", &|n| n == "MAA-Audio_API");
        assert_eq!(order.len(), 1);
        assert_eq!(search(&list, "friend").len(), 1);
        assert_eq!(strip_version("A-B_c-10.2.33"), "A-B_c");
        assert_eq!(strip_version("A-B"), "A-B");
    }

    #[test]
    fn mods_round_trip_through_the_library_text() {
        let m = Mod { game: "zelda64recomp".into(), key: "Big-Jackie_Mod".into(), title: "Jackie\nMod".into(), version: "1.0.6".into(),
            source: Source::Thunderstore { community: "zelda-64-recompiled".into(), package: "Big-Jackie_Mod".into() }, files: alloc::vec!["jackie.nrm".into(), "tex.rtz".into()],
            enabled: false, sha256: String::new(), checked: Checked::Unchecked, size: 2000, added_ms: 5, needs: alloc::vec!["MAA-Audio_API".into()] };
        let text = to_text(&[m.clone()]);
        let back = parse(&alloc::format!("[game]\nid=zelda64recomp\n{text}"));
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].title, "Jackie Mod");
        assert_eq!(Mod { title: "Jackie Mod".into(), ..m }, back[0]);
        // Paths that climb, and bad keys, are dropped.
        assert!(parse("[mod]\ngame=z\nkey=k\nsource=github:a/b\nfiles=../x.nrm\n").is_empty());
        assert!(parse("[mod]\ngame=z\nkey=../k\nsource=github:a/b\nfiles=x.nrm\n").is_empty());
        assert!(parse("[mod]\ngame=z\nkey=k\nsource=ftp:x\nfiles=x.nrm\n").is_empty());
        assert_eq!(Source::from_word("github:https://github.com/a/b").unwrap(), Source::GitHub("a/b".into()));
        assert_eq!(key_for(&Source::Url("https://x.org/files/My Mod.v2.zip?dl=1".into())), "My_Mod");
    }

    #[test]
    fn install_switch_off_update_and_prune() {
        let mut d = MemDisk::new();
        let g = zelda();
        let h = home("zelda64recomp");
        let pkg = zip(&[("manifest.json", b"{}"), ("icon.png", b"png"), ("README.md", b"hi"), ("mods/jackie.nrm", b"NRM1"), ("extra/notes.txt", b"x")]);
        disk::mkdirs(&mut d, library::DOWNLOADS).unwrap();
        disk::write_all(&mut d, "/data/sexport/downloads/m.part", &pkg).unwrap();
        let got = install(&mut d, "/data/sexport/downloads/m.part", "Big-Jackie_Mod-1.0.6.zip", &g, &h, "Big-Jackie_Mod", &BTreeSet::new(), None).unwrap();
        assert_eq!(got.files, ["jackie.nrm"]);
        let at = "/data/sexport/games/zelda64recomp/mods/jackie.nrm";
        assert_eq!(disk::read_all(&mut d, at, 100).unwrap(), b"NRM1");
        assert!(d.size("/data/sexport/downloads/zelda64recomp-Big-Jackie_Mod.stage").is_none());
        let mut m = Mod { game: g.id.clone(), key: "Big-Jackie_Mod".into(), title: "Jackie Mod".into(), version: "1.0.6".into(),
            source: Source::GitHub("a/b".into()), files: got.files, enabled: true, sha256: String::new(), checked: Checked::Unchecked, size: 4, added_ms: 0, needs: Vec::new() };
        set_enabled(&mut d, &mut m, &h, &g, false).unwrap();
        assert!(d.size(at).is_none());
        assert!(d.size(&alloc::format!("{at}.off")).is_some());
        set_enabled(&mut d, &mut m, &h, &g, true).unwrap();
        assert!(d.size(at).is_some());
        // Another mod with the same file is refused.
        disk::write_all(&mut d, "/data/sexport/downloads/n.part", b"NRM2").unwrap();
        let clash = install(&mut d, "/data/sexport/downloads/n.part", "jackie.nrm", &g, &h, "other", &owned(&[m.clone()], &g.id, "other"), None);
        assert!(clash.unwrap_err().contains("Another mod"));
        // A wrong kind of file is refused.
        assert!(install(&mut d, "/data/sexport/downloads/n.part", "readme.txt", &g, &h, "other", &BTreeSet::new(), None).is_err());
        // An update replaces the old files.
        let v2 = zip(&[("jackie2.nrm", b"NRM3")]);
        disk::write_all(&mut d, "/data/sexport/downloads/m.part", &v2).unwrap();
        let got = install(&mut d, "/data/sexport/downloads/m.part", "x.zip", &g, &h, "Big-Jackie_Mod", &BTreeSet::new(), Some(&m)).unwrap();
        assert!(d.size(at).is_none());
        m.files = got.files;
        prune(&mut d, &m, &h, &g);
        assert!(disk::walk(&mut d, "/data/sexport/games/zelda64recomp/mods").is_empty());
    }

    #[test]
    fn ports_without_kinds_keep_folders_and_drop_package_files() {
        let mut d = MemDisk::new();
        let mut g = zelda(); g.id = "sm64coopdx".into();
        let h = home("sm64coopdx");
        disk::write_all(&mut d, "/m.zip", &zip(&[("manifest.json", b"{}"), ("pack/a.lua", b"a"), ("pack/sub/b.png", b"b")])).unwrap();
        let got = install(&mut d, "/m.zip", "m.zip", &g, &h, "k", &BTreeSet::new(), None).unwrap();
        assert_eq!(got.files, ["pack/a.lua", "pack/sub/b.png"]);
    }

    #[test]
    fn links_of_every_kind() {
        let src = |t: &str| match parse_link(t) { Some(Link::Source(s)) => Some(s), _ => None };
        assert_eq!(src("https://gamebanana.com/mods/512345"), Some(Source::GameBanana(512345)));
        assert_eq!(src("gamebanana.com/mods/7?x=1"), Some(Source::GameBanana(7)));
        assert_eq!(src("https://www.nexusmods.com/skyrimspecialedition/mods/266?tab=files"), Some(Source::Nexus { domain: "skyrimspecialedition".into(), id: 266 }));
        assert_eq!(src("https://thunderstore.io/c/zelda-64-recompiled/p/MAA/Audio_API/"), Some(Source::Thunderstore { community: "zelda-64-recompiled".into(), package: "MAA-Audio_API".into() }));
        assert_eq!(src("https://github.com/a/b"), Some(Source::GitHub("a/b".into())));
        assert_eq!(src("a/b"), Some(Source::GitHub("a/b".into())));
        assert_eq!(src("https://github.com/a/b/releases/download/v1/x.nrm"), Some(Source::Url("https://github.com/a/b/releases/download/v1/x.nrm".into())));
        assert_eq!(src("https://example.org/m.zip"), Some(Source::Url("https://example.org/m.zip".into())));
        assert_eq!(parse_link("http://example.org/m.zip"), None);
        assert_eq!(parse_link("nxm://cyberpunk2077/mods/107/files/999?key=AbC-1&expires=1764900000&user_id=5"),
            Some(Link::Nxm { domain: "cyberpunk2077".into(), id: 107, file: 999, key: "AbC-1".into(), expires: 1764900000 }));
        assert_eq!(parse_link("nxm://x/mods/1/files/2?key=a%20b&expires=1"), None);
        for s in [Source::GameBanana(3), Source::Nexus { domain: "x1".into(), id: 9 }] { assert_eq!(Source::from_word(&s.word()), Some(s.clone())); assert!(is_key(&key_for(&s))); }
    }

    #[test]
    fn gamebanana_and_nexus_replies() {
        let list = parse_gamebanana_list(r#"{"_aMetadata":{"_nRecordCount":2},"_aRecords":[
            {"_idRow":11,"_sName":"Better Link","_aSubmitter":{"_sName":"Zora"},"_nLikeCount":4,"_nViewCount":900,"_tsDateModified":1764844903},
            {"_idRow":12,"_sName":"Old","_bIsObsolete":true}]}"#).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].source.clone(), list[0].owner.as_str(), list[0].updated.as_str()), (Source::GameBanana(11), "Zora", "2025-12-04"));
        let (name, _, files) = parse_gamebanana_mod(r#"{"_idRow":11,"_sName":"Better Link","_aFiles":[
            {"_idRow":1,"_sFile":"old.otr","_nFilesize":5,"_sDownloadUrl":"https://gamebanana.com/dl/1","_tsDateAdded":10},
            {"_idRow":2,"_sFile":"new.zip","_nFilesize":6,"_sDownloadUrl":"https://gamebanana.com/dl/2","_tsDateAdded":20},
            {"_idRow":3,"_sFile":"tool.zip","_sDownloadUrl":"https://gamebanana.com/dl/3","_tsDateAdded":30,"_bContainsExe":true}]}"#).unwrap();
        assert_eq!(name, "Better Link");
        assert_eq!(pick_file(&files, &home("shipwright")).unwrap().id, 2);
        let nx = parse_nexus_files(r#"{"files":[
            {"file_id":5,"file_name":"a-1.zip","category_name":"MAIN","size_in_bytes":100,"uploaded_timestamp":1,"version":"1"},
            {"file_id":6,"file_name":"a-0.zip","category_name":"OLD_VERSION","uploaded_timestamp":0},
            {"file_id":7,"file_name":"opt.zip","category_name":"OPTIONAL","uploaded_timestamp":9}]}"#).unwrap();
        assert_eq!(nx.len(), 2);
        assert_eq!(pick_file(&nx, &home("x")).unwrap().id, 5);
        assert_eq!(parse_nexus_link(r#"[{"name":"CDN","short_name":"cdn","URI":"https://cf-files.nexusmods.com/x.zip?md5=1"}]"#).as_deref(), Some("https://cf-files.nexusmods.com/x.zip?md5=1"));
        assert_eq!(nexus_link_url("d", 1, 2, Some(("k", 3))), "https://api.nexusmods.com/v1/games/d/mods/1/files/2/download_link.json?key=k&expires=3");
    }

    #[test]
    fn picks_the_mod_file_from_a_release() {
        let a = |n: &str| Asset { name: n.into(), size: 1, url: "https://x".into(), digest: None };
        let r = Release { tag: "v1".into(), name: String::new(), published: String::new(), prerelease: false, draft: false, notes: String::new(),
            assets: alloc::vec![a("Source code.zip"), a("SHA256SUMS"), a("cool.nrm")] };
        assert_eq!(pick_asset(&r, &home("zelda64recomp")), Some(2));
        let r2 = Release { assets: alloc::vec![a("source.zip"), a("pack.7z")], ..r };
        assert_eq!(pick_asset(&r2, &home("zelda64recomp")), Some(1));
    }
}
