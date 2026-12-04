// SPDX-License-Identifier: GPL-3.0-only
//! The games the person owns on Steam and Epic, shown beside Sexport's own library.
//!
//! Steam: the Web API's `GetOwnedGames` for their SteamID, with their own Web API key
//! from the system keychain (item `steampowered.com`, which the platform puts in the
//! address as `key=`; Sexport never sees it). A vanity profile address is resolved
//! first. Epic has no public library API, so the list comes from a file the person
//! picks: `legendary list --json` (Legendary) or Heroic's `legendary_library.json`.
//!
//! These games run through Crossdress (and Sexton, its gaming layer, later); Sexport
//! lists them so the whole collection is in one place.
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::json::{self, Value};
use crate::net::{self, Form, Request, Secret};

/// The owned games, as last fetched or imported.
pub const OWNED: &str = "/data/sexport/owned.txt";
/// The person's SteamID64.
pub const STEAM_ID: &str = "/data/sexport/steam.txt";
/// The largest reply or file taken (a large library is ~1 MiB of JSON).
pub const LIST_MAX: usize = 8 << 20;
const OWNED_MAX: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Shop { Steam, Epic }

impl Shop {
    pub fn word(self) -> &'static str { match self { Shop::Steam => "steam", Shop::Epic => "epic" } }
    pub fn name(self) -> &'static str { match self { Shop::Steam => "Steam", Shop::Epic => "Epic" } }
    fn from_word(w: &str) -> Option<Shop> { match w { "steam" => Some(Shop::Steam), "epic" => Some(Shop::Epic), _ => None } }
}

/// One owned game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owned {
    pub shop: Shop,
    /// Steam's app id or Epic's app name.
    pub id: String,
    pub title: String,
    /// Minutes played (Steam), 0 when unknown.
    pub minutes: u64,
    /// Seconds since 1970 of the last play (Steam), 0 when unknown.
    pub last: u64,
}

impl Owned {
    /// The game's page in its shop.
    pub fn page(&self) -> String {
        match self.shop {
            Shop::Steam => alloc::format!("https://store.steampowered.com/app/{}/", self.id),
            Shop::Epic => alloc::format!("https://store.epicgames.com/browse?q={}", net::piece(&self.title)),
        }
    }
    /// `12 h played`, `40 min played`, `Not played`.
    pub fn played(&self) -> String {
        match self.minutes {
            0 => "Not played".into(),
            m if m < 60 => alloc::format!("{m} min played"),
            m => alloc::format!("{} h played", m / 60),
        }
    }
}

fn clean(s: &str) -> String { s.chars().filter(|c| !c.is_control() && *c != '\t').take(200).collect::<String>().trim().to_string() }

pub fn to_text(list: &[Owned]) -> String {
    let mut s = String::from("# Sexport: games owned on Steam and Epic (shop, id, minutes, last played, title)\n");
    for o in list { s.push_str(&alloc::format!("{}\t{}\t{}\t{}\t{}\n", o.shop.word(), clean(&o.id), o.minutes, o.last, clean(&o.title))); }
    s
}

pub fn parse(text: &str) -> Vec<Owned> {
    text.lines().filter(|l| !l.starts_with('#')).filter_map(|l| {
        let f: Vec<&str> = l.splitn(5, '\t').collect();
        if f.len() != 5 || f[1].is_empty() { return None; }
        Some(Owned { shop: Shop::from_word(f[0])?, id: f[1].into(), minutes: f[2].parse().ok()?, last: f[3].parse().ok()?, title: f[4].into() })
    }).take(OWNED_MAX).collect()
}

/// Puts `new` (one shop's whole list) in place of that shop's games in `all`, sorted
/// by title.
pub fn replace(all: &mut Vec<Owned>, shop: Shop, new: Vec<Owned>) {
    all.retain(|o| o.shop != shop);
    all.extend(new);
    all.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()).then(a.shop.cmp(&b.shop)));
}

// ---- Steam -------------------------------------------------------------------

/// The person's Web API key, put in the address as `key=`.
pub fn steam_key() -> Secret { Secret { item: "steampowered.com".into(), header: "key", form: Form::Query } }

/// What the person typed for their Steam account: a SteamID64, a
/// `steamcommunity.com/profiles/ID` address, or a `/id/NAME` (vanity) address or name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SteamAccount { Id(u64), Vanity(String) }

impl SteamAccount {
    pub fn from_text(text: &str) -> Result<SteamAccount, String> {
        let t = text.trim().trim_end_matches('/');
        let t = t.strip_prefix("https://").or_else(|| t.strip_prefix("http://")).unwrap_or(t);
        let t = t.strip_prefix("www.").unwrap_or(t);
        let id = |s: &str| s.parse::<u64>().ok().filter(|n| *n > 0x0110_0001_0000_0000 && s.len() == 17);
        if let Some(rest) = t.strip_prefix("steamcommunity.com/profiles/") { return id(rest).map(SteamAccount::Id).ok_or_else(|| "That profile address has no SteamID in it".into()); }
        let name = t.strip_prefix("steamcommunity.com/id/").unwrap_or(t);
        if let Some(n) = id(name) { return Ok(SteamAccount::Id(n)); }
        if !name.is_empty() && name.len() <= 32 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') { return Ok(SteamAccount::Vanity(name.into())); }
        Err("Give your Steam profile's address, its custom name, or your SteamID64 (17 digits)".into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step { Resolve(String), Owned(u64), Done, Failed(String) }

/// Fetching the Steam library: resolve a vanity name if need be, then the games.
#[derive(Clone, Debug)]
pub struct SteamFetch {
    pub step: Step,
    /// The SteamID64 the list is for, once known.
    pub id: u64,
    pub games: Vec<Owned>,
}

impl SteamFetch {
    pub fn new(a: &SteamAccount) -> SteamFetch {
        let step = match a { SteamAccount::Id(n) => Step::Owned(*n), SteamAccount::Vanity(v) => Step::Resolve(v.clone()) };
        SteamFetch { step, id: if let SteamAccount::Id(n) = a { *n } else { 0 }, games: Vec::new() }
    }
    pub fn is_finished(&self) -> bool { matches!(self.step, Step::Done | Step::Failed(_)) }
    pub fn fail(&mut self, why: String) { self.step = Step::Failed(why); }

    pub fn request(&self) -> Option<Request> {
        let url = match &self.step {
            Step::Resolve(v) => alloc::format!("https://api.steampowered.com/ISteamUser/ResolveVanityURL/v1/?vanityurl={}", net::piece(v)),
            Step::Owned(id) => alloc::format!("https://api.steampowered.com/IPlayerService/GetOwnedGames/v1/?steamid={id}&include_appinfo=1&include_played_free_games=1&format=json"),
            Step::Done | Step::Failed(_) => return None,
        };
        Some(Request::get(&url, false, LIST_MAX).with(Some(steam_key())))
    }

    pub fn reply(&mut self, status: u16, body: &[u8]) {
        if status == 401 || status == 403 { return self.fail("Steam refused the Web API key. In Settings → Keychain, keep your key from steamcommunity.com/dev/apikey as item steampowered.com".into()); }
        if status == 429 { return self.fail("Steam asks to wait a little before asking again".into()); }
        if !(200..300).contains(&status) { return self.fail(alloc::format!("Steam answered {status}")); }
        let Ok(v) = json::parse(&String::from_utf8_lossy(body)) else { return self.fail("Steam's reply was damaged".into()) };
        let r = v.get("response");
        match self.step.clone() {
            Step::Resolve(name) => {
                let id = r.map(|r| r.text("steamid")).and_then(|s| s.parse::<u64>().ok());
                match id { Some(n) if n > 0 => { self.id = n; self.step = Step::Owned(n); } _ => self.fail(alloc::format!("Steam knows no profile named {name}")) }
            }
            Step::Owned(_) => match r {
                Some(r) if r.get("games").is_some() => { self.games = parse_steam(r); self.step = Step::Done; }
                // An empty response: the profile's game details aren't visible to this key.
                _ => self.fail("Steam didn't show the games: set your profile's Game details to Public, or use your own account's key".into()),
            },
            Step::Done | Step::Failed(_) => {}
        }
    }
}

fn parse_steam(r: &Value) -> Vec<Owned> {
    r.get("games").map(Value::arr).unwrap_or(&[]).iter().filter_map(|g| {
        let id = g.get("appid")?.u64()?;
        let title = clean(g.text("name"));
        Some(Owned { shop: Shop::Steam, id: id.to_string(), title: if title.is_empty() { alloc::format!("App {id}") } else { title },
            minutes: g.get("playtime_forever").and_then(Value::u64).unwrap_or(0), last: g.get("rtime_last_played").and_then(Value::u64).unwrap_or(0) })
    }).take(OWNED_MAX).collect()
}

// ---- Epic --------------------------------------------------------------------

/// Epic games from `legendary list --json` (a list of {app_name, app_title,
/// metadata}) or Heroic's `legendary_library.json` ({library: [{app_name, title}]}).
/// Add-ons (DLC) are left out.
pub fn parse_epic(text: &str) -> Result<Vec<Owned>, String> {
    let v = json::parse(text).map_err(|_| String::from("That file isn't a Legendary or Heroic library (not JSON)"))?;
    let list = match v.get("library") { Some(l) => l.arr(), None => v.arr() };
    if list.is_empty() && !matches!(v, Value::Arr(_)) { return Err("That file isn't a Legendary or Heroic library".into()); }
    let mut out: Vec<Owned> = list.iter().filter_map(|g| {
        let id = clean(g.text("app_name"));
        if id.is_empty() { return None; }
        let dlc = g.get("metadata").is_some_and(|m| m.get("mainGameItem").is_some()) || g.get("is_dlc").and_then(Value::bool) == Some(true);
        if dlc { return None; }
        let title = clean(if g.text("app_title").is_empty() { g.text("title") } else { g.text("app_title") });
        Some(Owned { shop: Shop::Epic, title: if title.is_empty() { id.clone() } else { title }, id, minutes: 0, last: 0 })
    }).take(OWNED_MAX).collect();
    out.dedup_by(|a, b| a.id == b.id);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_accounts_from_what_people_type() {
        assert_eq!(SteamAccount::from_text("76561197960287930").unwrap(), SteamAccount::Id(76561197960287930));
        assert_eq!(SteamAccount::from_text("https://steamcommunity.com/profiles/76561197960287930/").unwrap(), SteamAccount::Id(76561197960287930));
        assert_eq!(SteamAccount::from_text("https://steamcommunity.com/id/gabelogannewell").unwrap(), SteamAccount::Vanity("gabelogannewell".into()));
        assert!(SteamAccount::from_text("https://steamcommunity.com/profiles/12").is_err());
        assert!(SteamAccount::from_text("not a name!").is_err());
    }

    #[test]
    fn steam_library_through_a_vanity_name() {
        let mut f = SteamFetch::new(&SteamAccount::Vanity("me".into()));
        let r = f.request().unwrap();
        assert!(r.url.ends_with("ResolveVanityURL/v1/?vanityurl=me"));
        assert_eq!(r.secret.unwrap().form, Form::Query);
        f.reply(200, br#"{"response":{"steamid":"76561197960287930","success":1}}"#);
        assert!(f.request().unwrap().url.contains("steamid=76561197960287930&include_appinfo=1"));
        f.reply(200, br#"{"response":{"game_count":2,"games":[{"appid":620,"name":"Portal 2","playtime_forever":754,"rtime_last_played":1700000000},{"appid":70,"name":"Half-Life","playtime_forever":0}]}}"#);
        assert_eq!(f.step, Step::Done);
        assert_eq!(f.games[0], Owned { shop: Shop::Steam, id: "620".into(), title: "Portal 2".into(), minutes: 754, last: 1700000000 });
        assert_eq!(f.games[0].played(), "12 h played");
        let mut private = SteamFetch::new(&SteamAccount::Id(76561197960287930));
        private.reply(200, br#"{"response":{}}"#);
        assert!(matches!(private.step, Step::Failed(ref w) if w.contains("Public")));
        let mut refused = SteamFetch::new(&SteamAccount::Id(76561197960287930));
        refused.reply(403, b"");
        assert!(matches!(refused.step, Step::Failed(ref w) if w.contains("steampowered.com")));
    }

    #[test]
    fn epic_from_legendary_and_heroic_and_the_list_round_trips() {
        let legendary = r#"[{"app_name":"Fortnite","app_title":"Fortnite","metadata":{}},{"app_name":"dlc1","app_title":"Skin","metadata":{"mainGameItem":{}}}]"#;
        let l = parse_epic(legendary).unwrap();
        assert_eq!(l.iter().map(|o| o.title.as_str()).collect::<Vec<_>>(), ["Fortnite"]);
        let heroic = r#"{"library":[{"app_name":"Sugar","title":"Celeste","is_dlc":false}]}"#;
        assert_eq!(parse_epic(heroic).unwrap()[0].title, "Celeste");
        assert!(parse_epic("{\"x\":1}").is_err());
        let mut all = l;
        replace(&mut all, Shop::Steam, alloc::vec![Owned { shop: Shop::Steam, id: "620".into(), title: "Portal 2".into(), minutes: 5, last: 0 }]);
        replace(&mut all, Shop::Epic, parse_epic(heroic).unwrap());
        assert_eq!(all.iter().map(|o| o.title.as_str()).collect::<Vec<_>>(), ["Celeste", "Portal 2"]);
        assert_eq!(parse(&to_text(&all)), all);
    }
}
