// SPDX-License-Identifier: GPL-3.0-only
//! A game's file list, made when it is grafted, so Verify can later tell which of the
//! files the release put down were changed or lost (as Steam's "Verify integrity of
//! game files"). Saves and the mods folder are the person's, not the release's, so
//! they are left out. Kept outside the game's folder, in [`MANIFESTS`].
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::disk::{self, Disk};
use crate::library::{self, Game};
use crate::verify::{self, Hasher};

pub const MANIFESTS: &str = "/data/sexport/manifests";

/// One file the release put down: its path in the game's folder, size and SHA-256.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File { pub path: String, pub size: u64, pub sha256: String }

pub fn manifest_path(id: &str) -> String { disk::join(MANIFESTS, &alloc::format!("{id}.txt")) }

/// Whether `path` (in the game's folder) belongs to the person rather than the release.
fn theirs(g: &Game, path: &str) -> bool {
    let under = |dir: &str| !dir.is_empty() && (path == dir || path.starts_with(&alloc::format!("{dir}/")));
    under(g.saves.trim_matches('/')) || under(crate::mods::home(&g.id).folder.trim_matches('/'))
}

/// SHA-256 of a whole file, read a piece at a time.
pub fn hash_file(d: &mut dyn Disk, path: &str) -> Result<String, String> {
    let mut h = Hasher::new();
    let mut buf = alloc::vec![0u8; 256 * 1024];
    let mut at = 0u64;
    loop {
        let n = d.read_at(path, at, &mut buf)?;
        if n == 0 { break; }
        h.update(&buf[..n]);
        at += n as u64;
    }
    Ok(verify::hex(&h.finish()))
}

/// Lists and hashes every file of `g`'s folder that came with the release.
pub fn make(d: &mut dyn Disk, g: &Game) -> Result<Vec<File>, String> {
    let folder = g.folder();
    let mut out = Vec::new();
    for (path, size) in disk::walk(d, &folder) {
        if theirs(g, &path) { continue; }
        let sha256 = hash_file(d, &disk::join(&folder, &path))?;
        out.push(File { path, size, sha256 });
    }
    Ok(out)
}

pub fn to_text(files: &[File]) -> String {
    let mut s = String::from("# Sexport file list: SHA-256, size, path\n");
    for f in files { s.push_str(&alloc::format!("{} {} {}\n", f.sha256, f.size, f.path)); }
    s
}

pub fn parse(text: &str) -> Vec<File> {
    text.lines().filter(|l| !l.starts_with('#')).filter_map(|l| {
        let mut p = l.splitn(3, ' ');
        let sha256 = p.next()?.to_string();
        let size = p.next()?.parse().ok()?;
        let path = p.next()?.to_string();
        (sha256.len() == 64 && !path.is_empty() && !path.split('/').any(|c| c == "..")).then_some(File { path, size, sha256 })
    }).collect()
}

/// Makes `g`'s list and keeps it.
pub fn record(d: &mut dyn Disk, g: &Game) -> Result<usize, String> {
    let files = make(d, g)?;
    disk::mkdirs(d, MANIFESTS)?;
    disk::write_all(d, &manifest_path(&g.id), to_text(&files).as_bytes())?;
    Ok(files.len())
}

/// What Verify found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report { pub checked: usize, pub changed: Vec<String>, pub missing: Vec<String>, pub bytes: u64 }
impl Report {
    pub fn ok(&self) -> bool { self.changed.is_empty() && self.missing.is_empty() }
    pub fn words(&self) -> String {
        if self.ok() { return alloc::format!("All {} files match ({})", self.checked, library::size(self.bytes)); }
        let mut parts = Vec::new();
        if !self.changed.is_empty() { parts.push(alloc::format!("{} changed", self.changed.len())); }
        if !self.missing.is_empty() { parts.push(alloc::format!("{} missing", self.missing.len())); }
        alloc::format!("{} of {} files: {}", self.changed.len() + self.missing.len(), self.checked, parts.join(", "))
    }
}

/// Checks `g`'s files against its list. Err when there is no list (grafted before
/// Sexport kept them).
pub fn check(d: &mut dyn Disk, g: &Game) -> Result<Report, String> {
    let text = disk::read_all(d, &manifest_path(&g.id), 8 << 20).map_err(|_| String::from("Sexport has no file list for this game yet: Repair grafts it again and makes one"))?;
    let list = parse(&String::from_utf8_lossy(&text));
    let folder = g.folder();
    let mut r = Report::default();
    for f in list {
        r.checked += 1;
        let path = disk::join(&folder, &f.path);
        match d.size(&path) {
            None => r.missing.push(f.path),
            Some(n) if n != f.size => r.changed.push(f.path),
            Some(n) => { r.bytes += n; if hash_file(d, &path)? != f.sha256 { r.changed.push(f.path); } }
        }
    }
    Ok(r)
}

/// How much room one game takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Room { pub id: String, pub title: String, pub files: u64, pub mods: u64, pub backups: u64 }
impl Room { pub fn total(&self) -> u64 { self.files + self.backups } }

/// The room each grafted game takes (its folder, of which mods; its save backups),
/// largest first.
pub fn room(d: &mut dyn Disk, lib: &library::Library) -> Vec<Room> {
    let mut out: Vec<Room> = lib.games.iter().filter(|g| !g.is_system()).map(|g| {
        let files = disk::walk(d, &g.folder()).iter().map(|(_, n)| n).sum();
        let backups = disk::walk(d, &g.backups_folder()).iter().map(|(_, n)| n).sum();
        let mods = lib.mods_of(&g.id).map(|m| m.size).sum();
        Room { id: g.id.clone(), title: g.title.clone(), files, mods, backups }
    }).collect();
    out.sort_by(|a, b| b.total().cmp(&a.total()).then(a.title.cmp(&b.title)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::MemDisk;
    use crate::library::{Checked, Library, Runs};

    fn zelda() -> Game {
        Game { id: "zelda64recomp".into(), title: "Zelda".into(), repo: "Zelda64Recomp/Zelda64Recomp".into(), system: String::new(), version: "v1".into(), asset: String::new(),
            runs: Runs::Here, program: "Zelda64Recompiled".into(), saves: "saves".into(), sha256: String::new(), checked: Checked::GitHub, size: 0,
            added_ms: 0, played_ms: 0, last_played_ms: 0, favourite: false, prefs: Default::default() }
    }
    fn put(d: &mut MemDisk, path: &str, bytes: &[u8]) { disk::mkdirs(d, disk::parent(path)).unwrap(); disk::write_all(d, path, bytes).unwrap(); }

    #[test]
    fn verify_finds_changed_and_missing_files_but_not_saves_or_mods() {
        let mut d = MemDisk::new();
        let g = zelda();
        put(&mut d, "/data/sexport/games/zelda64recomp/Zelda64Recompiled", b"program");
        put(&mut d, "/data/sexport/games/zelda64recomp/assets/a.bin", b"aaaa");
        put(&mut d, "/data/sexport/games/zelda64recomp/assets/b.bin", b"bbbb");
        put(&mut d, "/data/sexport/games/zelda64recomp/saves/slot1", b"save");
        put(&mut d, "/data/sexport/games/zelda64recomp/mods/x.nrm", b"mod");
        assert_eq!(record(&mut d, &g).unwrap(), 3);
        assert!(check(&mut d, &g).unwrap().ok());
        assert_eq!(check(&mut d, &g).unwrap().words(), "All 3 files match (15 bytes)");
        // Saves and mods change all the time: never a problem.
        put(&mut d, "/data/sexport/games/zelda64recomp/saves/slot1", b"newer save");
        put(&mut d, "/data/sexport/games/zelda64recomp/mods/y.nrm", b"another");
        assert!(check(&mut d, &g).unwrap().ok());
        put(&mut d, "/data/sexport/games/zelda64recomp/assets/a.bin", b"aaab");
        d.remove("/data/sexport/games/zelda64recomp/assets/b.bin").unwrap();
        let r = check(&mut d, &g).unwrap();
        assert_eq!((r.changed.as_slice(), r.missing.as_slice()), (&["assets/a.bin".to_string()][..], &["assets/b.bin".to_string()][..]));
        assert_eq!(r.words(), "2 of 3 files: 1 changed, 1 missing");
    }

    #[test]
    fn no_list_says_repair() {
        let mut d = MemDisk::new();
        assert!(check(&mut d, &zelda()).unwrap_err().contains("Repair"));
    }

    #[test]
    fn lists_refuse_paths_that_climb_out() {
        let ok = "a".repeat(64);
        let files = parse(&alloc::format!("{ok} 3 ../../x\n{ok} 3 fine/name with space\nshort 3 y\n"));
        assert_eq!(files, [File { path: "fine/name with space".into(), size: 3, sha256: ok }]);
    }

    #[test]
    fn room_counts_files_and_backups_largest_first() {
        let mut d = MemDisk::new();
        let mut lib = Library::default();
        lib.put(zelda());
        let mut other = zelda(); other.id = "sm64".into(); other.title = "SM64".into();
        lib.put(other);
        put(&mut d, "/data/sexport/games/zelda64recomp/a", &[0; 100]);
        put(&mut d, "/data/sexport/backups/zelda64recomp/b.zip", &[0; 30]);
        put(&mut d, "/data/sexport/games/sm64/a", &[0; 10]);
        let r = room(&mut d, &lib);
        assert_eq!(r.iter().map(|r| (r.id.as_str(), r.files, r.backups)).collect::<Vec<_>>(), [("zelda64recomp", 100, 30), ("sm64", 10, 0)]);
    }
}
