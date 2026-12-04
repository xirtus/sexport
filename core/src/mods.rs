// SPDX-License-Identifier: GPL-3.0-only
//! Mods: extra files a port loads from its mods folder (Zelda 64: Recompiled's
//! `.nrm` packs, Ship of Harkinian's `.otr`/`.o2r` archives, texture packs, ...).
//!
//! A mod comes from one of three places:
//! - **Thunderstore**, the community mod site with an open API (Zelda 64:
//!   Recompiled has its own community there). Its packages name their
//!   dependencies, which are grafted first.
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
        "zelda64recomp" => Home { community: Some("zelda-64-recompiled"), folder: "mods", kinds: N64RECOMP },
        "cvlodrecomp" => Home { community: None, folder: "mods", kinds: N64RECOMP },
        "shipwright" | "2ship2harkinian" | "spaghettikart" | "starship" => Home { community: None, folder: "mods", kinds: SHIP },
        _ => Home { community: None, folder: "mods", kinds: &[] },
    }
}

/// Where a mod came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// `community` and the package's `Owner-Name`.
    Thunderstore { community: String, package: String },
    /// GitHub `owner/name`, newest release.
    GitHub(String),
    /// A plain https address of the file.
    Url(String),
}

impl Source {
    /// One line for the library: `thunderstore:community/Owner-Name`, `github:owner/name`, `url:https://…`.
    pub fn word(&self) -> String {
        match self {
            Source::Thunderstore { community, package } => alloc::format!("thunderstore:{community}/{package}"),
            Source::GitHub(repo) => alloc::format!("github:{repo}"),
            Source::Url(u) => alloc::format!("url:{u}"),
        }
    }
    pub fn from_word(w: &str) -> Option<Source> {
        let (kind, rest) = w.split_once(':')?;
        match kind {
            "thunderstore" => { let (c, p) = rest.split_once('/')?; (!c.is_empty() && !p.is_empty()).then(|| Source::Thunderstore { community: c.into(), package: p.into() }) }
            "github" => crate::release::repo_of(rest).map(Source::GitHub),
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
            Source::Url(u) => u.clone(),
        }
    }
    pub fn site(&self) -> &'static str { match self { Source::Thunderstore { .. } => "Thunderstore", Source::GitHub(_) => "GitHub", Source::Url(_) => "Web address" } }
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
pub fn parse_packages(text: &str) -> Result<Vec<Package>, &'static str> {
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
    let fail = |d: &mut dyn Disk, e: String| { let _ = disk::remove_tree(d, &stage); Err(e) };
    if moves.is_empty() {
        let what = if home.kinds.is_empty() { "no files".into() } else { alloc::format!("no {} files", home.kinds.join(" or ")) };
        return fail(d, alloc::format!("The mod has {what} in it"));
    }
    let mut names = BTreeSet::new();
    for (_, to, _) in &moves {
        if !safe_file(to) { return fail(d, alloc::format!("The mod has a file with a name that can't be used: {to}")); }
        if !names.insert(to.clone()) { return fail(d, alloc::format!("The mod has two files named {to}")); }
        if others.contains(to) { return fail(d, alloc::format!("Another mod already has {to}: switch that one off or prune it first")); }
    }
    if let Some(old) = replacing { remove_files(d, old, home, game); }
    let mut out = Installed::default();
    for (from, to, size) in moves {
        let dest = disk::join(&folder, &to);
        if let Err(e) = disk::mkdirs(d, disk::parent(&dest)) { return fail(d, e); }
        if d.size(&dest).is_some() { let _ = d.remove(&dest); }
        if let Err(e) = d.rename(&from, &dest) { return fail(d, e); }
        out.files.push(to);
        out.bytes += size;
    }
    let _ = disk::remove_tree(d, &stage);
    Ok(out)
}

fn remove_files(d: &mut dyn Disk, m: &Mod, home: &Home, game: &Game) {
    for f in &m.files { let _ = d.remove(&m.path_of(home, game, f)); }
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
        let list = parse_packages(LIST).unwrap();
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
    fn picks_the_mod_file_from_a_release() {
        let a = |n: &str| Asset { name: n.into(), size: 1, url: "https://x".into(), digest: None };
        let r = Release { tag: "v1".into(), name: String::new(), published: String::new(), prerelease: false, draft: false, notes: String::new(),
            assets: alloc::vec![a("Source code.zip"), a("SHA256SUMS"), a("cool.nrm")] };
        assert_eq!(pick_asset(&r, &home("zelda64recomp")), Some(2));
        let r2 = Release { assets: alloc::vec![a("source.zip"), a("pack.7z")], ..r };
        assert_eq!(pick_asset(&r2, &home("zelda64recomp")), Some(1));
    }
}
