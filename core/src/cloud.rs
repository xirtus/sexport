// SPDX-License-Identifier: GPL-3.0-only
//! Cloud saves: save backups kept in storage the person owns — a GitHub repository
//! (best private) or a WebDAV folder (Nextcloud, ownCloud, a NAS) — sealed on the
//! device first, so the storage only ever holds ciphertext. The platform seals and
//! opens with a key its keychain keeps (Leeloo Multipass on SexOS: Sexport never
//! sees the key), and fills in the sign-in from the same keychain.
//!
//! The folder holds one sealed file per backup and an index, `sexport-saves.txt`,
//! listing them with their SHA-256 (of the sealed bytes), so listing needs one GET
//! and a download is checked before it is opened.
//!
//! A [`Task`] is one operation (refresh the list, upload a backup, download one) as
//! a small machine: it says which [`Request`] to send next and takes each reply.
//! Google Drive (OAuth) and SFTP (SSH) stores come later.
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use sha2::{Digest, Sha256};

use crate::json;
use crate::net::{self, Form, Request, Secret};

/// Where the cloud settings are kept.
pub const SETTINGS: &str = "/data/sexport/cloud.txt";
/// Sealed copies on their way up or down (removed once done).
pub const SEALED: &str = "/data/sexport/sealed";
/// The index file in the cloud folder.
pub const INDEX: &str = "sexport-saves.txt";
/// The largest sealed save sent or taken.
pub const FILE_MAX: usize = 32 << 20;
const INDEX_MAX: usize = 1 << 20;
/// A reply that carries a file as base64 in JSON (GitHub).
const JSON_MAX: usize = FILE_MAX / 3 * 4 + (64 << 10);
const ENTRIES_MAX: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Store {
    /// A GitHub repository: files go through its contents API on `branch`, in `folder`.
    GitHub { repo: String, branch: String, folder: String },
    /// A WebDAV folder (`https://…`); the folder must exist.
    WebDav { url: String },
}

impl Store {
    /// From what the person typed: `github:owner/name[@branch][/folder]`, a
    /// github.com address, or a WebDAV `https://` folder address.
    pub fn from_text(text: &str) -> Result<Store, String> {
        let t = text.trim();
        let gh = t.strip_prefix("github:").or_else(|| t.strip_prefix("https://github.com/"));
        if let Some(rest) = gh {
            let mut parts = rest.trim_matches('/').splitn(3, '/');
            let (owner, name) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let folder = parts.next().unwrap_or("").trim_matches('/');
            let (name, branch) = match name.split_once('@') { Some((n, b)) => (n, b), None => (name, "main") };
            let ok = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) && s != "." && s != "..";
            if !ok(owner) || !ok(name.trim_end_matches(".git")) { return Err("Give the repository as github:owner/name".into()); }
            if branch.is_empty() || branch.bytes().any(|b| b <= b' ' || matches!(b, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')) || branch.contains("..") { return Err("That branch name can't be used".into()); }
            if folder.split('/').any(|p| p == ".." || p == ".") || folder.bytes().any(|b| b < b' ') { return Err("That folder can't be used".into()); }
            let folder = if folder.is_empty() { "sexport".to_string() } else { folder.into() };
            return Ok(Store::GitHub { repo: alloc::format!("{owner}/{}", name.trim_end_matches(".git")), branch: branch.into(), folder });
        }
        if t.starts_with("https://") && net::host(t).is_some() && !t.bytes().any(|b| b <= b' ') {
            return Ok(Store::WebDav { url: t.trim_end_matches('/').into() });
        }
        if t.starts_with("http://") { return Err("Plain http isn't used: anyone on the way could read the sign-in. Give the https address.".into()); }
        Err("Give github:owner/name for a GitHub repository, or the https address of a WebDAV folder".into())
    }

    pub fn to_text(&self) -> String {
        match self {
            Store::GitHub { repo, branch, folder } => alloc::format!("github:{repo}@{branch}/{folder}"),
            Store::WebDav { url } => url.clone(),
        }
    }

    /// `GitHub xirtus/saves (main, sexport/)`, for the window.
    pub fn words(&self) -> String {
        match self {
            Store::GitHub { repo, branch, folder } => alloc::format!("GitHub {repo} ({branch}, {folder}/)"),
            Store::WebDav { url } => alloc::format!("WebDAV {url}"),
        }
    }

    /// The keychain item that signs in, and how it goes in the request.
    pub fn secret(&self) -> Secret {
        match self {
            Store::GitHub { .. } => Secret { item: "github.com".into(), header: "authorization", form: Form::Bearer },
            Store::WebDav { url } => Secret { item: net::host(url).unwrap_or_default(), header: "authorization", form: Form::Basic },
        }
    }

    /// What the person puts in the keychain for this store.
    pub fn key_help(&self) -> String {
        match self {
            Store::GitHub { .. } => "a GitHub token (fine-grained, Contents read and write on that repository only) as keychain item github.com".into(),
            Store::WebDav { .. } => alloc::format!("user:app-password as keychain item {}", self.secret().item),
        }
    }

    fn contents(&self, rel: &str) -> String {
        match self {
            Store::GitHub { repo, folder, .. } => alloc::format!("https://api.github.com/repos/{repo}/contents/{}/{}", net::path(folder), net::path(rel)),
            Store::WebDav { url } => alloc::format!("{url}/{}", net::piece(rel)),
        }
    }

    /// Where a save is kept, relative to the folder.
    fn file_of(&self, e: &Entry) -> String {
        match self {
            Store::GitHub { .. } => alloc::format!("{}/{}.sealed", e.game, e.name),
            Store::WebDav { .. } => alloc::format!("sexport-{}-{}.sealed", e.game, e.name),
        }
    }

    fn get_index(&self) -> Request {
        match self {
            Store::GitHub { branch, .. } => Request::get(&alloc::format!("{}?ref={}", self.contents(INDEX), net::piece(branch)), true, INDEX_MAX * 2),
            Store::WebDav { .. } => Request::get(&self.contents(INDEX), false, INDEX_MAX),
        }
    }

    fn put(&self, rel: &str, data: &[u8], sha: Option<&str>, message: &str) -> Request {
        match self {
            Store::GitHub { branch, .. } => {
                let mut body = alloc::format!("{{\"message\":{},\"branch\":{},\"content\":\"{}\"", net::json_str(message), net::json_str(branch), net::base64(data));
                if let Some(s) = sha { body.push_str(&alloc::format!(",\"sha\":{}", net::json_str(s))); }
                body.push('}');
                Request::put(&self.contents(rel), true, body.into_bytes(), "application/json", 64 << 10)
            }
            Store::WebDav { .. } => Request::put(&self.contents(rel), false, data.to_vec(), "application/octet-stream", 64 << 10),
        }
    }

    fn get_file(&self, e: &Entry) -> Request {
        match self {
            Store::GitHub { repo, .. } => Request::get(&alloc::format!("https://api.github.com/repos/{repo}/git/blobs/{}", e.blob), true, JSON_MAX),
            Store::WebDav { .. } => Request::get(&self.contents(&self.file_of(e)), false, FILE_MAX),
        }
    }
}

/// The person's cloud settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub store: Option<Store>,
    /// Upload every new backup on its own.
    pub auto: bool,
}

impl Settings {
    pub fn to_text(&self) -> String {
        let mut s = String::from("# Sexport cloud saves\n");
        if let Some(st) = &self.store { s.push_str(&alloc::format!("store={}\n", st.to_text())); }
        s.push_str(if self.auto { "auto=on\n" } else { "auto=off\n" });
        s
    }
    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        for line in text.lines() {
            match line.split_once('=') {
                Some(("store", v)) => s.store = Store::from_text(v).ok(),
                Some(("auto", v)) => s.auto = v.trim() == "on",
                _ => {}
            }
        }
        s
    }
}

/// One save in the cloud.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub game: String,
    /// The backup's name (`id-2026-12-04_10-41-07.zip`).
    pub name: String,
    /// Sealed size.
    pub size: u64,
    /// SHA-256 of the sealed bytes, hex.
    pub sha256: String,
    /// GitHub's blob id (empty on WebDAV).
    pub blob: String,
}

/// A name that is safe as one file name: a game id or a backup name.
fn plain(s: &str) -> bool { !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) && !s.starts_with('.') }

pub fn index_text(entries: &[Entry]) -> String {
    let mut s = String::from("# Sexport cloud saves 1: game, backup, sealed size, SHA-256, blob. Each save is sealed on the device.\n");
    for e in entries { s.push_str(&alloc::format!("{}\t{}\t{}\t{}\t{}\n", e.game, e.name, e.size, e.sha256, e.blob)); }
    s
}

/// The index; lines that aren't right (a game or name that isn't a plain file
/// name, a bad hash) are skipped, so a damaged index can't reach outside Sexport's
/// folders.
pub fn parse_index(text: &str) -> Vec<Entry> {
    let mut v = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 5 || !plain(f[0]) || !plain(f[1]) || !f[1].ends_with(".zip") { continue; }
        let (Ok(size), true) = (f[2].parse::<u64>(), f[3].len() == 64 && f[3].bytes().all(|b| b.is_ascii_hexdigit())) else { continue };
        if !f[4].is_empty() && !(f[4].len() == 40 && f[4].bytes().all(|b| b.is_ascii_hexdigit())) { continue; }
        v.push(Entry { game: f[0].into(), name: f[1].into(), size, sha256: f[3].to_ascii_lowercase(), blob: f[4].into() });
        if v.len() >= ENTRIES_MAX { break; }
    }
    v
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| alloc::format!("{b:02x}")).collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op { Refresh, Upload, Download }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step { GetIndex, PutFile, PutIndex, GetFile, Done, Failed(String) }

/// One cloud operation.
#[derive(Clone, Debug)]
pub struct Task {
    pub store: Store,
    pub op: Op,
    pub step: Step,
    pub game: String,
    pub name: String,
    /// The cloud's index once read (and as written).
    pub index: Option<Vec<Entry>>,
    index_sha: Option<String>,
    sealed: Vec<u8>,
    entry: Option<Entry>,
    filed: bool,
    tries: u8,
    /// A download's sealed bytes, checked against the index.
    pub got: Option<Vec<u8>>,
    /// Words for the window when done.
    pub said: String,
}

impl Task {
    fn new(store: Store, op: Op, game: &str, name: &str) -> Task {
        Task { store, op, step: Step::GetIndex, game: game.into(), name: name.into(), index: None, index_sha: None, sealed: Vec::new(), entry: None, filed: false, tries: 0, got: None, said: String::new() }
    }
    pub fn refresh(store: Store) -> Task { Task::new(store, Op::Refresh, "", "") }
    /// Sends `sealed` (the backup `name` of `game`, sealed on the device).
    pub fn upload(store: Store, game: &str, name: &str, sealed: Vec<u8>) -> Task {
        let mut t = Task::new(store, Op::Upload, game, name);
        if !plain(game) || !plain(name) { t.step = Step::Failed("That backup's name can't go to the cloud".into()); }
        else if sealed.len() > FILE_MAX { t.step = Step::Failed(alloc::format!("That backup is larger than {} MiB", FILE_MAX >> 20)); }
        t.entry = Some(Entry { game: game.into(), name: name.into(), size: sealed.len() as u64, sha256: sha256_hex(&sealed), blob: String::new() });
        t.sealed = sealed;
        t
    }
    pub fn download(store: Store, game: &str, name: &str) -> Task { Task::new(store, Op::Download, game, name) }

    pub fn is_finished(&self) -> bool { matches!(self.step, Step::Done | Step::Failed(_)) }

    /// What to send now (None when finished).
    pub fn request(&self) -> Option<Request> {
        let secret = Some(self.store.secret());
        let r = match &self.step {
            Step::GetIndex => self.store.get_index(),
            Step::PutFile => {
                let e = self.entry.as_ref()?;
                self.store.put(&self.store.file_of(e), &self.sealed, None, &alloc::format!("Sexport: save {} {}", e.game, e.name))
            }
            Step::PutIndex => {
                let text = index_text(self.index.as_deref().unwrap_or(&[]));
                self.store.put(INDEX, text.as_bytes(), self.index_sha.as_deref(), "Sexport: save list")
            }
            Step::GetFile => self.store.get_file(self.entry.as_ref()?),
            Step::Done | Step::Failed(_) => return None,
        };
        Some(r.with(secret))
    }

    fn fail(&mut self, status: u16, what: &str) {
        let why = match status {
            401 | 403 => alloc::format!("The cloud refused the sign-in ({status}). In Settings → Keychain, keep {}.", self.store.key_help()),
            404 => alloc::format!("{what}: not found (404). Check the address, and that the folder exists."),
            0 => alloc::format!("{what}: no reply"),
            s => alloc::format!("{what}: the cloud answered {s}"),
        };
        self.step = Step::Failed(why);
    }

    fn github(&self) -> bool { matches!(self.store, Store::GitHub { .. }) }

    /// The reply to [`Task::request`].
    pub fn reply(&mut self, status: u16, body: &[u8]) {
        let ok = (200..300).contains(&status);
        match self.step.clone() {
            Step::GetIndex => {
                if status == 404 { self.index = Some(Vec::new()); self.index_sha = None; }
                else if !ok { return self.fail(status, "Reading the save list"); }
                else if self.github() {
                    let Ok(v) = json::parse(&String::from_utf8_lossy(body)) else { return self.fail(status, "The save list's reply was damaged") };
                    let Some(raw) = net::unbase64(v.text("content")) else { return self.fail(status, "The save list's reply was damaged") };
                    self.index_sha = Some(v.text("sha").into()).filter(|s: &String| !s.is_empty());
                    self.index = Some(parse_index(&String::from_utf8_lossy(&raw)));
                } else { self.index = Some(parse_index(&String::from_utf8_lossy(body))); }
                let list = self.index.clone().unwrap_or_default();
                match self.op {
                    Op::Refresh => { self.said = alloc::format!("{} saves in the cloud", list.len()); self.step = Step::Done; }
                    Op::Upload => {
                        let Some(e) = self.entry.clone() else { return self.fail(0, "Nothing to send") };
                        if list.iter().any(|o| o.game == e.game && o.name == e.name && o.sha256 == e.sha256) { self.said = "Already in the cloud".into(); self.step = Step::Done; }
                        else if self.filed { self.put_in_index(); }
                        else { self.step = Step::PutFile; }
                    }
                    Op::Download => match list.iter().find(|o| o.game == self.game && o.name == self.name) {
                        Some(e) if self.github() && e.blob.is_empty() => self.fail(0, "That save's entry is damaged"),
                        Some(e) => { self.entry = Some(e.clone()); self.step = Step::GetFile; }
                        None => self.step = Step::Failed("That save isn't in the cloud any more".into()),
                    },
                }
            }
            Step::PutFile => {
                if !ok { return self.fail(status, "Sending the save"); }
                if self.github() {
                    let blob = json::parse(&String::from_utf8_lossy(body)).ok().and_then(|v| v.get("content").map(|c| c.text("sha").to_string())).unwrap_or_default();
                    if blob.len() != 40 { return self.fail(status, "GitHub's reply didn't name the file"); }
                    if let Some(e) = self.entry.as_mut() { e.blob = blob; }
                }
                self.filed = true;
                self.sealed = Vec::new();
                self.put_in_index();
            }
            Step::PutIndex => {
                // Someone else changed the list meanwhile (another device): read it again.
                if matches!(status, 409 | 412 | 422) && self.tries < 3 { self.tries += 1; self.step = Step::GetIndex; return; }
                if !ok { return self.fail(status, "Writing the save list"); }
                self.said = "Uploaded to the cloud".into();
                self.step = Step::Done;
            }
            Step::GetFile => {
                if !ok { return self.fail(status, "Downloading the save"); }
                let data = if self.github() {
                    match json::parse(&String::from_utf8_lossy(body)).ok().and_then(|v| net::unbase64(v.text("content"))) { Some(d) => d, None => return self.fail(status, "The save's reply was damaged") }
                } else { body.to_vec() };
                let Some(e) = self.entry.as_ref() else { return self.fail(0, "Nothing asked for") };
                if data.len() as u64 != e.size || sha256_hex(&data) != e.sha256 { self.step = Step::Failed("The downloaded save doesn't match its SHA-256: it was changed or cut off, so it wasn't used".into()); return; }
                self.got = Some(data);
                self.said = "Downloaded from the cloud".into();
                self.step = Step::Done;
            }
            Step::Done | Step::Failed(_) => {}
        }
    }

    fn put_in_index(&mut self) {
        let Some(e) = self.entry.clone() else { return };
        let list = self.index.get_or_insert_with(Vec::new);
        list.retain(|o| !(o.game == e.game && o.name == e.name));
        list.push(e);
        list.sort_by(|a, b| (&a.game, &b.name).cmp(&(&b.game, &a.name)));
        self.step = Step::PutIndex;
    }

    pub fn words(&self) -> String {
        match &self.step {
            Step::GetIndex => "Reading the cloud's save list…".into(),
            Step::PutFile => "Uploading the sealed save…".into(),
            Step::PutIndex => "Updating the cloud's save list…".into(),
            Step::GetFile => "Downloading the sealed save…".into(),
            Step::Done => self.said.clone(),
            Step::Failed(w) => w.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::Method;

    fn gh() -> Store { Store::from_text("github:me/saves@main/sexport").unwrap() }

    #[test]
    fn stores_from_what_people_type() {
        assert_eq!(Store::from_text("github:me/saves").unwrap(), Store::GitHub { repo: "me/saves".into(), branch: "main".into(), folder: "sexport".into() });
        assert_eq!(Store::from_text("https://github.com/me/saves.git").unwrap().to_text(), "github:me/saves@main/sexport");
        assert_eq!(Store::from_text(&gh().to_text()).unwrap(), gh());
        assert_eq!(Store::from_text("https://cloud.example.org/remote.php/dav/files/me/Saves/").unwrap(), Store::WebDav { url: "https://cloud.example.org/remote.php/dav/files/me/Saves".into() });
        assert!(Store::from_text("http://nas.local/dav").unwrap_err().contains("Plain http"));
        assert!(Store::from_text("github:me/../x").is_err());
        assert!(Store::from_text("github:me/s/../x").is_err());
        assert_eq!(Store::from_text("https://nas.lan/dav").unwrap().secret(), Secret { item: "nas.lan".into(), header: "authorization", form: Form::Basic });
        let s = Settings { store: Some(gh()), auto: true };
        assert_eq!(Settings::parse(&s.to_text()), s);
        assert_eq!(Settings::parse(""), Settings::default());
    }

    #[test]
    fn index_refuses_names_that_could_escape() {
        let good = Entry { game: "zelda64recomp".into(), name: "zelda64recomp-2026-12-04_10-41-07.zip".into(), size: 9, sha256: "a".repeat(64), blob: "b".repeat(40) };
        let mut text = index_text(&[good.clone()]);
        text.push_str(&alloc::format!("../x\tn.zip\t1\t{}\t\n", "a".repeat(64)));
        text.push_str(&alloc::format!("g\t../../n.zip\t1\t{}\t\n", "a".repeat(64)));
        text.push_str("g\tn.zip\t1\tnothex\t\n");
        assert_eq!(parse_index(&text), [good]);
    }

    /// A pretend GitHub repository the task talks to.
    fn github_round(t: &mut Task, files: &mut alloc::collections::BTreeMap<String, (Vec<u8>, String)>) {
        let mut n = 0;
        while let Some(r) = t.request() {
            n += 1; assert!(n < 20);
            assert_eq!(r.secret.as_ref().unwrap().form, Form::Bearer);
            let path = r.url.split('?').next().unwrap().to_string();
            match r.method {
                Method::Get if path.contains("/git/blobs/") => {
                    let blob = path.rsplit('/').next().unwrap();
                    let data = files.values().find(|(_, b)| b == blob).map(|(d, _)| d.clone());
                    match data { Some(d) => t.reply(200, alloc::format!("{{\"content\":\"{}\",\"encoding\":\"base64\"}}", net::base64(&d)).as_bytes()), None => t.reply(404, b"") }
                }
                Method::Get => match files.get(&path) {
                    Some((d, sha)) => t.reply(200, alloc::format!("{{\"sha\":\"{sha}\",\"content\":\"{}\"}}", net::base64(d)).as_bytes()),
                    None => t.reply(404, b"{}"),
                },
                Method::Put => {
                    let v = json::parse(core::str::from_utf8(&r.body).unwrap()).unwrap();
                    let old = files.get(&path).map(|f| f.1.clone());
                    if v.get("sha").map(|s| s.str().unwrap().to_string()) != old { t.reply(409, b"{}"); continue; }
                    let data = net::unbase64(v.text("content")).unwrap();
                    let sha = sha256_hex(&data)[..40].to_string();
                    files.insert(path, (data, sha.clone()));
                    t.reply(201, alloc::format!("{{\"content\":{{\"sha\":\"{sha}\"}}}}").as_bytes());
                }
            }
        }
    }

    #[test]
    fn upload_list_and_download_through_github() {
        let mut files = alloc::collections::BTreeMap::new();
        let mut t = Task::upload(gh(), "zelda64recomp", "zelda64recomp-2026-12-04_10-41-07.zip", b"sealed bytes".to_vec());
        github_round(&mut t, &mut files);
        assert_eq!(t.step, Step::Done, "{}", t.words());
        assert!(files.contains_key("https://api.github.com/repos/me/saves/contents/sexport/zelda64recomp/zelda64recomp-2026-12-04_10-41-07.zip.sealed"));
        // The same save again is not sent twice.
        let mut again = Task::upload(gh(), "zelda64recomp", "zelda64recomp-2026-12-04_10-41-07.zip", b"sealed bytes".to_vec());
        github_round(&mut again, &mut files);
        assert_eq!(again.said, "Already in the cloud");
        // A second save; the list then holds both.
        let mut b = Task::upload(gh(), "zelda64recomp", "zelda64recomp-2026-12-05_09-00-00.zip", b"newer".to_vec());
        github_round(&mut b, &mut files);
        let mut r = Task::refresh(gh());
        github_round(&mut r, &mut files);
        let list = r.index.clone().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "zelda64recomp-2026-12-05_09-00-00.zip", "newest first");
        let mut d = Task::download(gh(), "zelda64recomp", "zelda64recomp-2026-12-04_10-41-07.zip");
        github_round(&mut d, &mut files);
        assert_eq!(d.got.as_deref(), Some(&b"sealed bytes"[..]));
        // A changed file in the cloud is refused.
        for (data, _) in files.values_mut() { if data == b"newer" { *data = b"NEWER".to_vec(); } }
        let mut bad = Task::download(gh(), "zelda64recomp", "zelda64recomp-2026-12-05_09-00-00.zip");
        github_round(&mut bad, &mut files);
        assert!(matches!(bad.step, Step::Failed(ref w) if w.contains("SHA-256")), "{:?}", bad.step);
    }

    #[test]
    fn webdav_sends_raw_files_and_says_when_the_sign_in_is_refused() {
        let store = Store::from_text("https://nas.lan/dav/saves").unwrap();
        let mut t = Task::upload(store.clone(), "g1", "g1-a.zip", b"x".to_vec());
        let r = t.request().unwrap();
        assert_eq!((r.method, r.url.as_str()), (Method::Get, "https://nas.lan/dav/saves/sexport-saves.txt"));
        t.reply(404, b"");
        let r = t.request().unwrap();
        assert_eq!((r.method, r.url.as_str(), &r.body[..]), (Method::Put, "https://nas.lan/dav/saves/sexport-g1-g1-a.zip.sealed", &b"x"[..]));
        t.reply(201, b"");
        let r = t.request().unwrap();
        assert!(core::str::from_utf8(&r.body).unwrap().contains("g1\tg1-a.zip\t1\t"));
        t.reply(204, b"");
        assert_eq!(t.step, Step::Done);
        let mut d = Task::refresh(store);
        d.reply(401, b"");
        assert!(d.words().contains("user:app-password as keychain item nas.lan"), "{}", d.words());
    }
}
