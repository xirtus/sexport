// SPDX-License-Identifier: GPL-3.0-only
//! Sexport's window, on Weft, laid out like Steam's client: a top bar with Library,
//! Catalog and Downloads and a search field; the library's games down the left; and
//! the page on the right: a grid of covers, a game's page (banner, Play, play time,
//! saves, what it needs, where it came from), the catalog of ports, or the downloads.
//!
//! All of it runs on the host for tests. The program (main.rs) does the files and the
//! network: it acts on the [`Do`]s this hands back and tells it what changed.
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use weft::text::Fonts;
use weft::{ButtonStyle, Command, DialogId, DialogValue, Fill, Id, Layout, Menu, Response, Rows, TextStyle, Ui};

use crate::catalog::{self, Method, Port};
use crate::cover::{self, Art};
use crate::job::{self, Job, Queue, Step};
use crate::mods::{self, Package};
use crate::library::{self, Game, Library, Runs};
use crate::saves::Backup;
use crate::files::{Report, Room};
use crate::cloud;
use crate::stores;

/// What the program should do for the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    /// Start the game, full screen.
    Play(String),
    /// Download and unpack the newest release of `repo` as game `id`.
    Graft { id: String, title: String, repo: String },
    /// Look for a newer release of a grafted game, and graft it if there is one.
    Update(String),
    Cancel(String),
    /// Remove the game's files (its saves are backed up first).
    Prune(String),
    Backup(String),
    Restore { id: String, backup: String },
    /// Save a copy of a backup somewhere the person picks (Loom's Save box).
    Export { id: String, backup: String },
    /// Put a backup the person picks (Loom's Open box) among the game's backups.
    Import(String),
    /// A picture the person picks becomes the game's cover.
    Cover(String),
    /// Show the game's folder in Loom.
    Folder(String),
    /// The game's page opened: list its backups (`set_backups`).
    Opened(String),
    /// The library changed (favourite): write it.
    SaveLibrary,
    /// Fetch the list of mods the game's Thunderstore community offers.
    LoadMods(String),
    /// Graft Thunderstore package `package` (`Owner-Name`) and what it needs.
    GraftMod { game: String, package: String },
    /// Graft a mod from a link the person pasted (any site Sexport knows, an
    /// `nxm://` link, `owner/name`, or an https address).
    AddMod { game: String, link: String },
    /// Switch a mod on or off.
    ToggleMod { game: String, key: String, on: bool },
    /// Graft the newest version of a mod.
    UpdateMod { game: String, key: String },
    /// Remove a mod's files.
    PruneMod { game: String, key: String },
    /// Look for newer releases of every grafted game and newer versions of every mod.
    UpdateAll,
    /// Check the game's files against the list made when it was grafted (`set_verify`).
    Verify(String),
    /// Download the grafted version again and unpack it over the game's files.
    Repair(String),
    /// The Storage page opened: measure each game (`set_room`).
    Storage,
    /// Keep save backups in this store (already checked), or None to stop.
    CloudSetup(Option<cloud::Store>),
    /// Upload every new backup on its own.
    CloudAuto(bool),
    /// Read the cloud's save list again (`set_cloud`).
    CloudRefresh,
    /// Seal backup `backup` of game `id` and upload it.
    CloudUpload { id: String, backup: String },
    /// Fetch the Steam library of this account (and remember it).
    SteamConnect(stores::SteamAccount),
    /// Fetch the Steam library again.
    SteamRefresh,
    /// Read an Epic library file the person picks (Legendary or Heroic).
    EpicImport,
    /// Graft a game listed by another of the person's devices, with its mods.
    GraftElsewhere(String),
    /// Stop offering a game from another device.
    Forget(String),
    /// Download save `name` of game `id` and open it among its backups.
    CloudDownload { id: String, name: String },
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page { Library, Catalog, Downloads, Game(String), Mods(String), Storage, Owned }

#[derive(Clone, Debug, PartialEq, Eq)]
enum Action { Nav(Page), Open(String), Play(String), Graft(String), Update(String), Cancel(String), Prune(String), Backup(String), Restore, Export, Import(String), Cover(String), Folder(String), Add, Retry(String),
    Mods(String), GraftMod(String), GraftLink(String), AddMod, UpdateMod(String), UpdateAllMods, PruneMod(String), LoadMods(String),
    UpdateAll, Filter(Shelf), Verify(String), Repair(String), Args(String), Collections(String),
    CloudSetup, CloudRefresh, CloudUpload, CloudDownload(String), GraftElsewhere(String), Forget(String),
    SteamConnect, SteamRefresh, EpicImport, Big(usize) }

/// Which games the library shows: all, favourites, or one of the person's collections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shelf { All, Favourites, Collection(String) }

/// What a game's page and card show, from the library, the catalog or both.
#[derive(Clone, Debug)]
pub struct Info {
    pub id: String,
    pub title: String,
    pub system: String,
    pub method: Option<Method>,
    pub needs: String,
    pub about: String,
    pub repo: String,
    pub colours: (u32, u32, u32),
}

impl Info {
    fn of_port(p: &Port) -> Info {
        Info { id: p.id.into(), title: p.title.into(), system: p.system.into(), method: Some(p.method), needs: p.needs.into(), about: p.about.into(), repo: p.repo.into(), colours: p.colours }
    }
    fn of_game(g: &Game) -> Info {
        match catalog::find(&g.id) {
            Some(p) => Info { title: g.title.clone(), ..Info::of_port(p) },
            None => {
                // A game added from GitHub: colours from its name.
                let s = cover::seed_of(&g.id);
                let pick = |k: u32| [0x2A1B5Eu32, 0x14325E, 0x3B0F4F, 0x1E5631, 0x5E1028, 0x24262B][(s >> k) as usize % 6];
                Info { id: g.id.clone(), title: g.title.clone(), system: if g.system.is_empty() { "PC port".into() } else { g.system.clone() }, method: None,
                    needs: "See the project's page for the game files it needs".into(), about: alloc::format!("Added from github.com/{}.", g.repo), repo: g.repo.clone(),
                    colours: (pick(0), 0x08080C, [0xF2B035u32, 0x7FD3FF, 0x4BE3C1, 0xF08A3C][(s >> 7) as usize % 4]) }
            }
        }
    }
}

/// The game id for a repository added by hand: its name, lowercased, letters and digits.
pub fn id_for_repo(repo: &str, taken: impl Fn(&str) -> bool) -> String {
    let name = repo.rsplit('/').next().unwrap_or(repo);
    let mut id: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).take(40).collect();
    if id.is_empty() { id = "game".into(); }
    let base = id.clone();
    let mut n = 2;
    while taken(&id) { id = alloc::format!("{base}{n}"); n += 1; }
    id
}

fn disk_join(a: &str, b: &str) -> String { crate::disk::join(a, b) }

/// `text`, cut to `n` characters with an ellipsis.
fn short(text: &str, n: usize) -> String {
    if text.chars().count() <= n { return text.into(); }
    let mut s: String = text.chars().take(n - 1).collect();
    s = String::from(s.trim_end());
    s.push('…');
    s
}

/// One card's size in layout units: the capsule and the room around it.
const CARD_W: f32 = 168.0;
const CAPSULE_W: f32 = 150.0;
const CAPSULE_H: f32 = 225.0;
const GAP: f32 = 16.0;

pub struct Sexport {
    pub library: Library,
    pub queue: Queue,
    pub page: Page,
    /// Backups of the game whose page is open.
    pub backups: Vec<Backup>,
    nav: [(Id, Page); 3],
    pub search: Id,
    pub side: Id,
    side_ids: Vec<String>,
    pub main: Id,
    status: Id,
    actions: Vec<(Id, Action)>,
    /// Progress bars and their words on the page, by game id, updated in place.
    progress: Vec<(String, Id, Id)>,
    backup_list: Option<Id>,
    fav: Option<Id>,
    cols: usize,
    capsules: BTreeMap<String, Vec<u32>>,
    banners: BTreeMap<String, Vec<u32>>,
    fonts: Fonts,
    asking_repo: Option<DialogId>,
    asking_prune: Option<(DialogId, String)>,
    asking_restore: Option<(DialogId, String, String)>,
    asking_mod_link: Option<(DialogId, String)>,
    asking_mod_prune: Option<(DialogId, String, String)>,
    asking_args: Option<(DialogId, String)>,
    asking_collections: Option<(DialogId, String)>,
    /// The library's shelf.
    pub shelf: Shelf,
    /// The game page's "Start full screen" switch.
    fullscreen_switch: Option<Id>,
    /// What Verify last found, by game.
    pub verified: BTreeMap<String, Result<Report, String>>,
    /// The Storage page's measures, once made.
    pub rooms: Option<Vec<Room>>,
    /// Games owned on Steam and Epic.
    pub owned: Vec<stores::Owned>,
    /// The Steam account the list is for.
    pub steam_id: Option<u64>,
    /// What fetching or importing last said.
    pub owned_words: String,
    asking_steam: Option<DialogId>,
    /// Games another of the person's devices has and this one doesn't (with their mods).
    pub elsewhere: Library,
    /// Where save backups are kept in the cloud, and whether they go up on their own.
    pub cloud: cloud::Settings,
    /// The cloud's saves, once read.
    pub cloud_list: Option<Vec<cloud::Entry>>,
    /// What the cloud last said (or is doing).
    pub cloud_words: String,
    asking_cloud: Option<DialogId>,
    cloud_switch: Option<Id>,
    /// Each Thunderstore community's packages, by game id, once fetched.
    pub mod_lists: BTreeMap<String, Vec<Package>>,
    /// The mod switches on the page: (switch, mod key).
    mod_switches: Vec<(Id, String)>,
    mod_search: Option<Id>,
    mod_query: String,
    /// Shown in the status bar until the next change.
    pub note: String,
    /// Big Picture, while it shows.
    pub big: Option<Big>,
    big_root: Id,
    /// What Big Picture hides: the top bar, the split, the status line.
    chrome: Vec<(Id, Layout)>,
}

/// A controller's buttons (or the keys standing in for them) in Big Picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pad { Up, Down, Left, Right, A, B, Start }

/// Where Big Picture's selection is: a game on the shelf, or one of its actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Big { pub game: usize, pub action: Option<usize> }

const BIG_KEYS: [(&str, &str, &str); 7] = [
    ("sexport.big.up", "Up", "Up"), ("sexport.big.down", "Down", "Down"), ("sexport.big.left", "Left", "Left"), ("sexport.big.right", "Right", "Right"),
    ("sexport.big.a", "Select", "Enter"), ("sexport.big.b", "Back", "Backspace"), ("sexport.big.start", "Leave Big Picture", "Escape"),
];

/// What a Big Picture action does.
#[derive(Clone, Debug, PartialEq, Eq)]
enum BigAct { Play, Backup, Favourite, Update, Leave }

fn cmd(ui: &mut Ui, id: &str, label: &str, keys: Option<&str>, icon: Option<&str>) {
    let mut c = Command::new(id, label);
    if let Some(k) = keys { c = c.shortcut(k); }
    if let Some(i) = icon { c = c.icon(i); }
    ui.commands.add(c);
}

const GAME_COMMANDS: [&str; 8] = ["sexport.play", "sexport.update", "sexport.verify", "sexport.backup", "sexport.favourite", "sexport.cover", "sexport.folder", "sexport.prune"];

impl Sexport {
    pub fn build(ui: &mut Ui, library: Library) -> Sexport {
        cmd(ui, "sexport.add", "Add a Game from GitHub…", Some("Ctrl+N"), Some("add"));
        cmd(ui, "sexport.import", "Import Save Backup…", None, Some("open"));
        cmd(ui, "sexport.quit", "Quit", Some("Ctrl+Q"), None);
        cmd(ui, "sexport.library", "Library", Some("Ctrl+1"), None);
        cmd(ui, "sexport.catalog", "Catalog", Some("Ctrl+2"), None);
        cmd(ui, "sexport.downloads", "Downloads", Some("Ctrl+3"), None);
        cmd(ui, "sexport.storage", "Storage", Some("Ctrl+4"), Some("disk"));
        cmd(ui, "sexport.owned", "Steam & Epic Games", Some("Ctrl+5"), None);
        cmd(ui, "sexport.updateall", "Check All for Updates", Some("Shift+F5"), Some("refresh"));
        cmd(ui, "sexport.verify", "Verify Files", None, None);
        cmd(ui, "sexport.find", "Find a Game", Some("Ctrl+F"), Some("search"));
        cmd(ui, "sexport.bigpicture", "Big Picture Mode", Some("Shift+F11"), Some("gamepad"));
        // Big Picture's keys, on only while it shows (a controller's buttons come as `pad`).
        for (id, label, key) in BIG_KEYS { cmd(ui, id, label, Some(key), None); ui.commands.set_enabled(id, false); }
        cmd(ui, "sexport.play", "Play", Some("Ctrl+Enter"), None);
        cmd(ui, "sexport.update", "Check for Update", Some("F5"), Some("refresh"));
        cmd(ui, "sexport.backup", "Back Up Saves", Some("Ctrl+B"), Some("save"));
        ui.commands.add(Command::new("sexport.favourite", "Favourite").shortcut("Ctrl+D").checked(false));
        cmd(ui, "sexport.cover", "Choose Cover Picture…", None, None);
        cmd(ui, "sexport.folder", "Show Files in Loom", None, Some("folder"));
        cmd(ui, "sexport.prune", "Prune…", Some("Delete"), Some("trash"));
        cmd(ui, "sexport.about", "About Sexport", None, Some("info"));
        let root = ui.root();
        ui.set_layout(root, Layout::column());
        let menubar = ui.menubar(root, vec![
            Menu::new("File").command("sexport.add").command("sexport.import").separator().command("sexport.quit"),
            Menu::new("View").command("sexport.library").command("sexport.catalog").command("sexport.downloads").command("sexport.storage").command("sexport.owned").separator().command("sexport.find").command("sexport.bigpicture").separator().command("weft.palette"),
            Menu::new("Game").command("sexport.play").command("sexport.update").command("sexport.updateall").command("sexport.verify").command("sexport.backup").command("sexport.favourite").separator().command("sexport.cover").command("sexport.folder").separator().command("sexport.prune"),
            Menu::new("Help").command("sexport.about"),
        ]);
        // The top bar: name, the three places, search.
        let top = ui.panel(root, Fill::Surface, Layout::row().gap(6.0).padding_xy(14.0, 8.0).fill_width());
        let brand = ui.text(top, "SEXPORT", TextStyle::Heading);
        ui.set_layout(brand, Layout::default().width(110.0));
        let mut nav = Vec::new();
        for (label, page) in [("Library", Page::Library), ("Catalog", Page::Catalog), ("Downloads", Page::Downloads)] {
            let b = ui.button(top, label);
            ui.set_button_style(b, ButtonStyle::Flat);
            nav.push((b, page));
        }
        let gap = ui.group(top, Layout::row().grow(1.0));
        let _ = gap;
        let search = ui.field(top, "", "Search games");
        ui.set_layout(search, Layout::default().width(230.0));
        ui.set_label(search, "Search games");
        // Games on the left, the page on the right.
        let split = ui.split(root, false, 0.22);
        ui.set_layout(split, Layout::row().fill());
        let left = ui.panel(split, Fill::Surface, Layout::column().gap(4.0).padding(8.0).fill());
        let caption = ui.text(left, "GAMES", TextStyle::Caption);
        ui.set_label(caption, "Your games");
        let side = ui.list(left, &[]);
        ui.set_layout(side, Layout::default().fill());
        ui.set_label(side, "Your games");
        // The split sizes its panes; the page scrolls inside the right one.
        let pane = ui.group(split, Layout::column().fill());
        let main = ui.scroll(pane);
        ui.set_layout(main, Layout::column().fill());
        // Big Picture: one dark page over everything, hidden until asked for.
        let big_root = ui.panel(root, Fill::Window, Layout::default().width(0.0).height(0.0));
        ui.set_visible(big_root, false);
        let status = ui.text(root, "", TextStyle::Caption);
        ui.set_layout(status, Layout::default().fill_width().padding_xy(14.0, 4.0));
        ui.set_label(status, "Status");
        // With the layouts they have when shown (Weft still lays out hidden widgets, so
        // Big Picture also folds them to nothing).
        let chrome = vec![(menubar, Layout::default().fill_width()), (top, Layout::row().gap(6.0).padding_xy(14.0, 8.0).fill_width()), (split, Layout::row().fill()), (status, Layout::default().fill_width().padding_xy(14.0, 4.0))];
        let nav: [(Id, Page); 3] = [nav[0].clone(), nav[1].clone(), nav[2].clone()];
        let mut s = Sexport { library, queue: Queue::default(), page: Page::Library, backups: Vec::new(), nav, search, side, side_ids: Vec::new(), main, status,
            actions: Vec::new(), progress: Vec::new(), backup_list: None, fav: None, cols: 0, capsules: BTreeMap::new(), banners: BTreeMap::new(), fonts: Fonts::new(),
            asking_repo: None, asking_prune: None, asking_restore: None, asking_mod_link: None, asking_mod_prune: None, asking_args: None, asking_collections: None,
            shelf: Shelf::All, fullscreen_switch: None, cloud: cloud::Settings::default(), elsewhere: Library::default(), owned: Vec::new(), steam_id: None, owned_words: String::new(), asking_steam: None, cloud_list: None, cloud_words: String::new(), asking_cloud: None, cloud_switch: None, verified: BTreeMap::new(), rooms: None,
            mod_lists: BTreeMap::new(), mod_switches: Vec::new(), mod_search: None, mod_query: String::new(), note: String::new(), big: None, big_root, chrome };
        s.cols = s.columns(ui);
        s.refresh(ui);
        s
    }

    /// The left pane's share of the window.
    fn ratio(&self, ui: &Ui) -> f32 {
        ui.parent(self.main).and_then(|p| ui.parent(p)).map_or(0.22, |s| ui.split_ratio(s)).clamp(0.05, 0.95)
    }

    /// How many cards fit across the page.
    fn columns(&self, ui: &Ui) -> usize {
        let (w, _) = ui.logical_size();
        let room = w * (1.0 - self.ratio(ui)) - 40.0;
        ((room + GAP) / (CARD_W + GAP)).max(1.0) as usize
    }

    /// The games on the left, in library order.
    fn fill_side(&mut self, ui: &mut Ui) {
        let rows: Vec<Vec<String>> = self.library.sorted().iter().map(|g| {
            let mark = if self.queue.busy(&g.id) { "↓ " } else if g.favourite { "★ " } else { "" };
            vec![alloc::format!("{mark}{}", g.title)]
        }).collect();
        self.side_ids = self.library.sorted().iter().map(|g| g.id.clone()).collect();
        ui.set_rows(self.side, Rows(rows));
        let at = match &self.page { Page::Game(id) | Page::Mods(id) => self.side_ids.iter().position(|s| s == id), _ => None };
        ui.select_row(self.side, at);
    }

    /// Builds the page again (after a change to the library, the page or the search).
    pub fn refresh(&mut self, ui: &mut Ui) {
        if self.big.is_some() { return self.big_page(ui); }
        self.fill_side(ui);
        for (b, p) in &self.nav {
            let here = match (&self.page, p) { (Page::Game(_) | Page::Mods(_) | Page::Storage | Page::Owned, Page::Library) => true, (a, b) => a == b };
            ui.set_button_style(*b, if here { ButtonStyle::Primary } else { ButtonStyle::Flat });
        }
        let on_game = matches!(self.page, Page::Game(_));
        for c in GAME_COMMANDS { ui.commands.set_enabled(c, on_game); }
        if let Page::Game(id) = &self.page {
            let g = self.library.get(id);
            ui.commands.set_enabled("sexport.play", g.is_some_and(|g| g.runs == Runs::Here));
            ui.commands.set_enabled("sexport.update", g.is_some_and(|g| !g.is_system()));
            ui.commands.set_enabled("sexport.verify", g.is_some_and(|g| !g.is_system()));
            ui.commands.set_enabled("sexport.prune", g.is_some_and(|g| !g.is_system()));
            ui.commands.set_enabled("sexport.backup", g.is_some_and(|g| !g.is_system()));
            ui.commands.set_checked("sexport.favourite", g.is_some_and(|g| g.favourite));
        }
        ui.clear(self.main);
        self.actions.clear();
        self.progress.clear();
        self.backup_list = None;
        self.fav = None;
        self.mod_switches.clear();
        self.mod_search = None;
        self.fullscreen_switch = None;
        self.cloud_switch = None;
        let page = self.page.clone();
        match page {
            Page::Library => self.library_page(ui),
            Page::Catalog => self.catalog_page(ui),
            Page::Downloads => self.downloads_page(ui),
            Page::Game(id) => self.game_page(ui, &id),
            Page::Mods(id) => self.mods_page(ui, &id),
            Page::Storage => self.storage_page(ui),
            Page::Owned => self.owned_page(ui),
        }
        self.status_line(ui);
    }

    fn query(&self, ui: &Ui) -> String { ui.text_of(self.search).trim().to_lowercase() }
    fn matches(q: &str, title: &str, system: &str) -> bool { q.is_empty() || title.to_lowercase().contains(q) || system.to_lowercase().contains(q) }

    fn body(&self, ui: &mut Ui) -> Id { ui.group(self.main, Layout::column().gap(14.0).padding(20.0).fill_width().shrink(0.0)) }

    fn heading(ui: &mut Ui, parent: Id, title: &str, sub: &str) {
        let h = ui.group(parent, Layout::column().gap(2.0).fill_width());
        ui.text(h, title, TextStyle::Title);
        if !sub.is_empty() { ui.text(h, sub, TextStyle::Caption); }
    }

    fn button(&mut self, ui: &mut Ui, parent: Id, text: &str, style: ButtonStyle, a: Action) -> Id {
        let b = ui.button(parent, text);
        ui.set_button_style(b, style);
        self.actions.push((b, a));
        b
    }

    fn capsule(&mut self, info: &Info) -> Vec<u32> {
        if let Some(c) = self.capsules.get(&info.id) { return c.clone(); }
        let art = Art { title: &info.title, system: &info.system, colours: info.colours, seed: cover::seed_of(&info.id) };
        let c = cover::capsule(&mut self.fonts, &art);
        self.capsules.insert(info.id.clone(), c.clone());
        c
    }
    fn banner(&mut self, info: &Info) -> Vec<u32> {
        if let Some(c) = self.banners.get(&info.id) { return c.clone(); }
        let art = Art { title: &info.title, system: &info.system, colours: info.colours, seed: cover::seed_of(&info.id) };
        let c = cover::banner(&mut self.fonts, &art);
        self.banners.insert(info.id.clone(), c.clone());
        c
    }

    /// The person's own picture as a game's cover (already decoded).
    pub fn set_cover(&mut self, ui: &mut Ui, id: &str, w: usize, h: usize, pixels: &[u32]) {
        self.capsules.insert(id.into(), cover::fill(w, h, pixels, cover::CAPSULE.0, cover::CAPSULE.1));
        self.banners.insert(id.into(), cover::fill(w, h, pixels, cover::BANNER.0, cover::BANNER.1));
        self.refresh(ui);
    }

    /// The words under a library card.
    fn state_words(&self, g: &Game) -> String {
        if let Some(j) = self.queue.for_game(&g.id).filter(|j| !j.is_finished()) { return j.words(); }
        match g.runs {
            Runs::Here if g.last_played_ms > 0 => alloc::format!("Played {}", library::play_time(g.played_ms)),
            Runs::Here => "Ready to play".into(),
            Runs::Crossdress => "Waits for Crossdress".into(),
        }
    }

    fn card(&mut self, ui: &mut Ui, grid: Id, info: &Info, caption: &str) -> Id {
        let card = ui.card(grid, Layout::column().gap(6.0).padding(8.0).width(CARD_W));
        let px = self.capsule(info);
        let img = ui.image(card, cover::CAPSULE.0, cover::CAPSULE.1, px);
        ui.set_layout(img, Layout::default().width(CAPSULE_W).height(CAPSULE_H));
        ui.set_label(img, &alloc::format!("{} cover", info.title));
        let t = self.button(ui, card, &short(&info.title, 20), ButtonStyle::Flat, Action::Open(info.id.clone()));
        ui.set_tooltip(t, &info.title);
        ui.set_label(t, &alloc::format!("Open {}", info.title));
        ui.set_layout(t, Layout::default().fill_width());
        let c = ui.text(card, caption, TextStyle::Caption);
        ui.set_layout(c, Layout::default().fill_width());
        card
    }

    fn grid(&self, ui: &mut Ui, parent: Id) -> Id { ui.group(parent, Layout::grid(self.cols as u16).gap(GAP).fill_width()) }

    fn library_page(&mut self, ui: &mut Ui) {
        let body = self.body(ui);
        let q = self.query(ui);
        let shelf = self.shelf.clone();
        let on_shelf = |g: &Game| match &shelf { Shelf::All => true, Shelf::Favourites => g.favourite, Shelf::Collection(c) => g.in_collection(c) };
        let games: Vec<Game> = self.library.sorted().into_iter().filter(|g| on_shelf(g) && Self::matches(&q, &g.title, &g.system)).cloned().collect();
        let total = self.library.games.len();
        Self::heading(ui, body, "Library", &match (total, q.is_empty()) {
            (1, true) => "1 game".into(), (n, true) => alloc::format!("{n} games"), (_, false) => alloc::format!("{} of {total} games match", games.len()),
        });
        // Shelves, as Steam's collections, then the library's tools.
        let bar = ui.group(body, Layout::row().gap(6.0).fill_width());
        let mut shelves = vec![(Shelf::All, "All Games".to_string()), (Shelf::Favourites, "Favourites".to_string())];
        for c in self.library.collections() { shelves.push((Shelf::Collection(c.clone()), c)); }
        for (sh, label) in shelves {
            let style = if sh == self.shelf { ButtonStyle::Primary } else { ButtonStyle::Flat };
            self.button(ui, bar, &label, style, Action::Filter(sh));
        }
        ui.group(bar, Layout::row().grow(1.0));
        let n_updatable = self.library.games.iter().filter(|g| !g.is_system() && !g.repo.is_empty()).count();
        if n_updatable > 0 { self.button(ui, bar, "Check All for Updates", ButtonStyle::Flat, Action::UpdateAll); }
        self.button(ui, bar, "Steam & Epic", ButtonStyle::Flat, Action::Nav(Page::Owned));
        self.button(ui, bar, "Storage", ButtonStyle::Flat, Action::Nav(Page::Storage));
        self.elsewhere_card(ui, body);
        // The last game played, large, first: as Steam's "Continue playing".
        if q.is_empty() {
            if let Some(g) = games.iter().filter(|g| g.last_played_ms > 0 && g.runs == Runs::Here).max_by_key(|g| g.last_played_ms).cloned() {
                let row = ui.card(body, Layout::row().gap(14.0).padding(12.0).fill_width());
                let info = Info::of_game(&g);
                let px = self.capsule(&info);
                let img = ui.image(row, cover::CAPSULE.0, cover::CAPSULE.1, px);
                ui.set_layout(img, Layout::default().width(80.0).height(120.0));
                let col = ui.group(row, Layout::column().gap(4.0).grow(1.0));
                ui.text(col, "CONTINUE PLAYING", TextStyle::Caption);
                ui.text(col, &g.title, TextStyle::Heading);
                ui.text(col, &alloc::format!("Last played {} · {}", library::stamp(g.last_played_ms), library::play_time(g.played_ms)), TextStyle::Caption);
                self.button(ui, row, "Play", ButtonStyle::Primary, Action::Play(g.id.clone()));
            }
        }
        if games.is_empty() {
            let empty = ui.card(body, Layout::column().gap(8.0).padding(16.0).fill_width());
            ui.text(empty, if total == 0 { "No games yet" } else if q.is_empty() { "No games on this shelf" } else { "No game matches your search" }, TextStyle::Heading);
            ui.paragraph(empty, "The Catalog lists native PC ports of console games. Graft one and it lands here, ready for its first start.");
            self.button(ui, empty, "Open the Catalog", ButtonStyle::Primary, Action::Nav(Page::Catalog));
            return;
        }
        let grid = self.grid(ui, body);
        for g in &games {
            let info = Info::of_game(g);
            let words = self.state_words(g);
            let card = self.card(ui, grid, &info, &words);
            if g.runs == Runs::Here { self.button(ui, card, "Play", ButtonStyle::Primary, Action::Play(g.id.clone())); }
            if let Some(j) = self.queue.for_game(&g.id).filter(|j| !j.is_finished()) {
                let bar = ui.progress(card, j.fraction());
                ui.set_layout(bar, Layout::default().fill_width());
                let words = ui.children(card).get(2).copied().unwrap_or(card);
                self.progress.push((g.id.clone(), bar, words));
            }
        }
    }

    fn catalog_page(&mut self, ui: &mut Ui) {
        let body = self.body(ui);
        Self::heading(ui, body, "Catalog", "Native PC ports of console games, from their developers' GitHub releases");
        let intro = ui.card(body, Layout::column().gap(6.0).padding(12.0).fill_width());
        ui.paragraph(intro, "Each port is a fan-made program rebuilt from the original game, by static recompilation or from a decompilation. None of them includes the game: each asks for your own copy of the original's files the first time it starts. Sexport downloads only the port's program, checks its SHA-256, and keeps your saves backed up.");
        let row = ui.row(intro);
        self.button(ui, row, "Add a Game from GitHub…", ButtonStyle::Normal, Action::Add);
        let q = self.query(ui);
        let ports: Vec<&'static Port> = catalog::PORTS.iter().filter(|p| Self::matches(&q, p.title, p.system)).collect();
        if ports.is_empty() { ui.text(body, "No port matches your search.", TextStyle::Body); return; }
        let grid = self.grid(ui, body);
        for p in ports {
            let info = Info::of_port(p);
            let card = self.card(ui, grid, &info, &alloc::format!("{} · {}", p.system, if p.method == Method::Recompiled { "Recompiled" } else { "Decompiled" }));
            let id: String = p.id.into();
            if let Some(j) = self.queue.for_game(&id).filter(|j| !j.is_finished()) {
                let bar = ui.progress(card, j.fraction());
                ui.set_layout(bar, Layout::default().fill_width());
                let words = ui.text(card, &j.words(), TextStyle::Caption);
                self.progress.push((id, bar, words));
            } else if self.library.get(p.id).is_some() {
                let b = self.button(ui, card, "In Library", ButtonStyle::Normal, Action::Open(id));
                ui.set_tooltip(b, "Open its page");
            } else {
                self.button(ui, card, "Graft", ButtonStyle::Primary, Action::Graft(id));
            }
        }
        // The games that came with SexOS are in the library already.
    }

    fn downloads_page(&mut self, ui: &mut Ui) {
        let body = self.body(ui);
        let active = self.queue.jobs.iter().filter(|j| !j.is_finished()).count();
        Self::heading(ui, body, "Downloads", &match active { 0 => "Nothing downloading".into(), 1 => "1 download".into(), n => alloc::format!("{n} downloads") });
        if self.queue.jobs.is_empty() {
            ui.paragraph(body, "Grafts and updates show here while they download, are checked and unpack.");
            return;
        }
        let jobs: Vec<Job> = self.queue.jobs.clone();
        for j in &jobs {
            let row = ui.card(body, Layout::row().gap(12.0).padding(12.0).fill_width());
            let info = match self.library.get(j.game()) { Some(g) => Info::of_game(g), None => catalog::find(&j.id).map(Info::of_port).unwrap_or(Info { id: j.id.clone(), title: j.title.clone(), system: "PC port".into(), method: None, needs: String::new(), about: String::new(), repo: j.repo.clone(), colours: (0x2A1B5E, 0x08080C, 0xF2B035) }) };
            let px = self.capsule(&info);
            let img = ui.image(row, cover::CAPSULE.0, cover::CAPSULE.1, px);
            ui.set_layout(img, Layout::default().width(48.0).height(72.0));
            let col = ui.group(row, Layout::column().gap(4.0).grow(1.0));
            ui.text(col, &j.title, TextStyle::Heading);
            let file = if j.asset_name().is_empty() { j.repo.clone() } else { alloc::format!("{} · {}", j.version(), j.asset_name()) };
            ui.text(col, &file, TextStyle::Caption);
            let bar = ui.progress(col, j.fraction());
            ui.set_layout(bar, Layout::default().fill_width());
            let words = ui.text(col, &j.words(), TextStyle::Caption);
            if j.is_finished() { ui.set_visible(bar, false); }
            self.progress.push((j.id.clone(), bar, words));
            match &j.step {
                Step::Done if j.is_mod() => { self.button(ui, row, "Mods", ButtonStyle::Normal, Action::Mods(j.game().into())); }
                Step::Done if self.library.get(&j.id).is_some() => { self.button(ui, row, "Open", ButtonStyle::Normal, Action::Open(j.id.clone())); }
                Step::Failed(_) | Step::Cancelled => { self.button(ui, row, "Try Again", ButtonStyle::Normal, Action::Retry(j.id.clone())); }
                s if !matches!(s, Step::Done) => { self.button(ui, row, "Cancel", ButtonStyle::Danger, Action::Cancel(j.id.clone())); }
                _ => {}
            }
        }
    }

    fn game_page(&mut self, ui: &mut Ui, id: &str) {
        let game = self.library.get(id).cloned();
        let Some(info) = game.as_ref().map(Info::of_game).or_else(|| catalog::find(id).map(Info::of_port)) else {
            self.page = Page::Library;
            return self.library_page(ui);
        };
        let body = self.body(ui);
        // The banner, as wide as the page.
        let (w, _) = ui.logical_size();
        let wide = (w * (1.0 - self.ratio(ui)) - 54.0).max(240.0);
        let px = self.banner(&info);
        let img = ui.image(body, cover::BANNER.0, cover::BANNER.1, px);
        ui.set_layout(img, Layout::default().width(wide).height(wide * cover::BANNER.1 as f32 / cover::BANNER.0 as f32));
        ui.set_label(img, &alloc::format!("{} banner", info.title));
        // The action bar: Play (or Graft, or the download), then the facts.
        let bar = ui.card(body, Layout::row().gap(18.0).padding(14.0).fill_width());
        let busy = self.queue.for_game(id).filter(|j| !j.is_finished()).cloned();
        match (&game, &busy) {
            (_, Some(j)) => {
                let col = ui.group(bar, Layout::column().gap(4.0).width(260.0));
                let p = ui.progress(col, j.fraction());
                ui.set_layout(p, Layout::default().fill_width());
                let words = ui.text(col, &j.words(), TextStyle::Caption);
                self.progress.push((id.into(), p, words));
                self.button(ui, bar, "Cancel", ButtonStyle::Danger, Action::Cancel(id.into()));
            }
            (Some(g), None) if g.runs == Runs::Here => { let b = self.button(ui, bar, "▶  Play", ButtonStyle::Primary, Action::Play(id.into())); ui.set_layout(b, Layout::default().width(150.0).height(40.0)); ui.focus(Some(b)); }
            (Some(_), None) => {
                let b = self.button(ui, bar, "Needs Crossdress", ButtonStyle::Normal, Action::Play(id.into()));
                ui.set_tooltip(b, "This is a Linux build. It plays once Crossdress carries games (Vulkan graphics first).");
            }
            (None, None) => { let b = self.button(ui, bar, "Graft", ButtonStyle::Primary, Action::Graft(id.into())); ui.set_layout(b, Layout::default().width(150.0).height(40.0)); }
        }
        let facts: Vec<(&str, String)> = match &game {
            Some(g) => vec![
                ("LAST PLAYED", if g.last_played_ms > 0 { library::stamp(g.last_played_ms) } else { "Never".into() }),
                ("PLAY TIME", if g.played_ms > 0 { library::play_time(g.played_ms) } else { "None yet".into() }),
                ("VERSION", g.version.clone()),
                ("SIZE", if g.size > 0 { library::size(g.size) } else { "—".into() }),
            ],
            None => vec![("SYSTEM", info.system.clone()), ("KIND", info.method.map_or("PC port", Method::words).into())],
        };
        for (k, v) in facts {
            let f = ui.group(bar, Layout::column().gap(2.0));
            ui.text(f, k, TextStyle::Caption);
            ui.text(f, &v, TextStyle::Body);
        }
        // The game's tools, in a row under the bar.
        if let Some(g) = &game {
            let tools = ui.group(body, Layout::row().gap(8.0).fill_width());
            let fav = ui.switch(tools, "Favourite", g.favourite);
            self.fav = Some(fav);
            if !g.is_system() {
                let n = self.library.mods_of(id).count();
                self.button(ui, tools, &if n == 0 { "Mods".to_string() } else { alloc::format!("Mods ({n})") }, ButtonStyle::Flat, Action::Mods(id.into()));
                self.button(ui, tools, "Check for Update", ButtonStyle::Flat, Action::Update(id.into()));
                self.button(ui, tools, "Show Files in Loom", ButtonStyle::Flat, Action::Folder(id.into()));
            }
            self.button(ui, tools, "Choose Cover Picture…", ButtonStyle::Flat, Action::Cover(id.into()));
            if !g.is_system() { self.button(ui, tools, "Prune…", ButtonStyle::Flat, Action::Prune(id.into())); }
        }
        // The game's settings and its files, as Steam's Properties.
        if let Some(g) = game.as_ref().filter(|g| !g.is_system()) {
            let card = ui.card(body, Layout::column().gap(8.0).padding(14.0).fill_width());
            ui.text(card, "Settings", TextStyle::Heading);
            let sw = ui.switch(card, "Start full screen, without a title bar", g.prefs.fullscreen);
            self.fullscreen_switch = Some(sw);
            let row = ui.row(card);
            let args = if g.prefs.args.is_empty() { "Launch options: none".to_string() } else { alloc::format!("Launch options: {}", short(&g.prefs.args, 60)) };
            let t = ui.text(row, &args, TextStyle::Body);
            ui.set_layout(t, Layout::default().grow(1.0));
            self.button(ui, row, "Change…", ButtonStyle::Flat, Action::Args(id.into()));
            let row = ui.row(card);
            let cols = if g.prefs.collections.is_empty() { "Collections: none".to_string() } else { alloc::format!("Collections: {}", g.prefs.collections.join(", ")) };
            let t = ui.text(row, &cols, TextStyle::Body);
            ui.set_layout(t, Layout::default().grow(1.0));
            self.button(ui, row, "Change…", ButtonStyle::Flat, Action::Collections(id.into()));
            let row = ui.row(card);
            let (words, bad) = match self.verified.get(id) {
                None => ("Files: not checked yet. Verify compares them with the list made when the game was grafted.".to_string(), false),
                Some(Ok(r)) => (alloc::format!("Files: {}", r.words()), !r.ok()),
                Some(Err(e)) => (alloc::format!("Files: {e}"), true),
            };
            let t = ui.text(row, &words, TextStyle::Body);
            ui.set_layout(t, Layout::default().grow(1.0));
            self.button(ui, row, "Verify Files", ButtonStyle::Normal, Action::Verify(id.into()));
            if bad { self.button(ui, row, "Repair", ButtonStyle::Primary, Action::Repair(id.into())); }
        }
        // About, what it needs, where it came from.
        let left = ui.card(body, Layout::column().gap(8.0).padding(14.0).fill_width());
        ui.text(left, "About", TextStyle::Heading);
        ui.paragraph(left, &info.about);
        ui.text(left, "What you need", TextStyle::Heading);
        ui.paragraph(left, &info.needs);
        if let Some(notes) = game.as_ref().and_then(|_| self.queue.for_game(id)).and_then(|j| j.release.as_ref()).map(|r| r.notes.clone()).filter(|n| !n.is_empty()) {
            ui.text(left, "Release notes", TextStyle::Heading);
            let short: String = notes.chars().take(1200).collect();
            ui.paragraph(left, &short);
        }
        let right = ui.card(body, Layout::column().gap(6.0).padding(14.0).fill_width());
        ui.text(right, "Details", TextStyle::Heading);
        let line = |ui: &mut Ui, k: &str, v: &str| { let r = ui.group(right, Layout::column().gap(1.0).fill_width()); ui.text(r, k, TextStyle::Caption); let t = ui.text(r, v, TextStyle::Body); ui.set_layout(t, Layout::default().fill_width()); };
        line(ui, "System", &info.system);
        line(ui, "Made by", &info.method.map_or("A PC port", Method::words).to_string());
        if !info.repo.is_empty() { line(ui, "Source", &alloc::format!("github.com/{}", info.repo)); }
        if let Some(g) = &game {
            line(ui, "Check", g.checked.words());
            if !g.sha256.is_empty() {
                let r = ui.group(right, Layout::column().gap(1.0).fill_width());
                ui.text(r, "SHA-256", TextStyle::Caption);
                let t = ui.text(r, &g.sha256, TextStyle::Mono);
                ui.set_layout(t, Layout::default().fill_width());
            }
            if !g.asset.is_empty() { line(ui, "File", &g.asset); }
            if g.is_system() { line(ui, "Saves", "Kept by the game in its own folder"); } else { line(ui, "Folder", &g.folder()); }
        }
        // Saves: a game Sexport grafted keeps them in its folder, backed up here. A game
        // that came with SexOS keeps them in its own folder, which only it can open.
        if let Some(g) = game.as_ref().filter(|g| !g.is_system()) {
            let saves = ui.card(body, Layout::column().gap(8.0).padding(14.0).fill_width());
            ui.text(saves, "Saves", TextStyle::Heading);
            ui.text(saves, &alloc::format!("Kept in {}; backed up before every update, restore and prune, and whenever you ask.", g.saves_folder()), TextStyle::Caption);
            if self.backups.is_empty() {
                ui.text(saves, "No backups yet.", TextStyle::Body);
            } else {
                let rows: Vec<Vec<String>> = self.backups.iter().map(|b| vec![b.when(), library::size(b.size)]).collect();
                let list = ui.list_with(saves, Box::new(Rows(rows)), vec![weft::Column::new("Backed up", 220.0), weft::Column::new("Size", 100.0).right()]);
                ui.set_layout(list, Layout::default().fill_width().height((self.backups.len().min(6) as f32 + 1.0) * ui.theme().row_height() + 8.0));
                ui.set_label(list, "Save backups");
                ui.select_row(list, Some(0));
                self.backup_list = Some(list);
            }
            let row = ui.row(saves);
            self.button(ui, row, "Back Up Now", ButtonStyle::Normal, Action::Backup(id.into()));
            if !self.backups.is_empty() {
                self.button(ui, row, "Restore…", ButtonStyle::Normal, Action::Restore);
                self.button(ui, row, "Export…", ButtonStyle::Flat, Action::Export);
            }
            self.button(ui, row, "Import…", ButtonStyle::Flat, Action::Import(id.into()));
            self.cloud_saves(ui, saves, id);
        }
    }

    /// Shows or leaves Big Picture: the library as large art, for a controller and a TV.
    pub fn set_big(&mut self, ui: &mut Ui, on: bool) {
        if on == self.big.is_some() { return; }
        let at = match &self.page { Page::Game(id) => self.big_games().iter().position(|g| &g.id == id).unwrap_or(0), _ => 0 };
        self.big = on.then_some(Big { game: at, action: None });
        for (c, l) in self.chrome.clone() {
            ui.set_visible(c, !on);
            ui.set_layout(c, if on { Layout::default().width(0.0).height(0.0) } else { l });
        }
        ui.set_visible(self.big_root, on);
        ui.set_layout(self.big_root, if on { Layout::column().gap(18.0).padding(36.0).fill() } else { Layout::default().width(0.0).height(0.0) });
        for (id, _, _) in BIG_KEYS { ui.commands.set_enabled(id, on); }
        ui.focus(None);
        if on { self.big_page(ui); } else { ui.clear(self.big_root); self.refresh(ui); }
    }

    /// The shelf: games that play here first (last played first), then the rest.
    fn big_games(&self) -> Vec<Game> {
        let mut v: Vec<Game> = self.library.sorted().into_iter().cloned().collect();
        v.sort_by_key(|g| (g.runs != Runs::Here, core::cmp::Reverse(g.last_played_ms)));
        v
    }

    fn big_actions(&self, g: &Game) -> Vec<(String, BigAct)> {
        let mut v = Vec::new();
        if g.runs == Runs::Here && !self.queue.busy(&g.id) { v.push(("Play".into(), BigAct::Play)); }
        if !g.is_system() && !g.repo.is_empty() { v.push(("Check for Update".into(), BigAct::Update)); }
        if !g.is_system() { v.push(("Back Up Saves".into(), BigAct::Backup)); }
        v.push((if g.favourite { "Unfavourite" } else { "Favourite" }.into(), BigAct::Favourite));
        v.push(("Leave Big Picture".into(), BigAct::Leave));
        v
    }

    /// A controller button in Big Picture.
    pub fn pad(&mut self, ui: &mut Ui, p: Pad) -> Vec<Do> {
        let Some(mut b) = self.big.clone() else { return Vec::new() };
        let games = self.big_games();
        if games.is_empty() { if matches!(p, Pad::B | Pad::Start) { self.set_big(ui, false); } return Vec::new(); }
        b.game = b.game.min(games.len() - 1);
        let g = games[b.game].clone();
        let acts = self.big_actions(&g);
        let mut out = Vec::new();
        match (p, b.action) {
            (Pad::Start, _) => { self.set_big(ui, false); return out; }
            (Pad::Left, None) => b.game = b.game.saturating_sub(1),
            (Pad::Right, None) => b.game = (b.game + 1).min(games.len() - 1),
            (Pad::Down, None) => b.action = Some(0),
            (Pad::A, None) => b.action = Some(0),
            (Pad::B, None) => { self.set_big(ui, false); return out; }
            (Pad::Left, Some(i)) => b.action = Some(i.saturating_sub(1)),
            (Pad::Right, Some(i)) => b.action = Some((i + 1).min(acts.len() - 1)),
            (Pad::Up | Pad::B, Some(_)) => b.action = None,
            (Pad::Down, Some(_)) => {}
            (Pad::Up, None) => {}
            (Pad::A, Some(i)) => match acts.get(i).map(|a| a.1.clone()) {
                Some(BigAct::Play) => out.push(Do::Play(g.id.clone())),
                Some(BigAct::Backup) => out.push(Do::Backup(g.id.clone())),
                Some(BigAct::Update) => out.push(Do::Update(g.id.clone())),
                Some(BigAct::Favourite) => {
                    if let Some(x) = self.library.get_mut(&g.id) { x.favourite = !x.favourite; }
                    out.push(Do::SaveLibrary);
                }
                Some(BigAct::Leave) => { self.set_big(ui, false); return out; }
                None => {}
            },
        }
        if b.action.is_some() && b.game != self.big.as_ref().map_or(0, |x| x.game) { b.action = None; }
        self.big = Some(b);
        self.big_page(ui);
        out
    }

    fn big_page(&mut self, ui: &mut Ui) {
        let root = self.big_root;
        ui.clear(root);
        self.actions.clear();
        let Some(b) = self.big.clone() else { return };
        let games = self.big_games();
        let top = ui.group(root, Layout::row().gap(12.0).fill_width());
        let brand = ui.text(top, "SEXPORT", TextStyle::Title);
        ui.set_label(brand, "Sexport Big Picture");
        ui.group(top, Layout::row().grow(1.0));
        ui.text(top, &alloc::format!("{} games", games.len()), TextStyle::Heading);
        if games.is_empty() {
            ui.paragraph(root, "No games yet. Leave Big Picture to graft some from the catalog.");
            return;
        }
        let at = b.game.min(games.len() - 1);
        let g = &games[at];
        let info = Info::of_game(g);
        // The selected game, large: its banner, title and what can be done.
        let hero = ui.group(root, Layout::row().gap(24.0).fill_width());
        let art = self.banner(&info);
        let img = ui.image(hero, cover::BANNER.0, cover::BANNER.1, art);
        ui.set_layout(img, Layout::default().width(620.0).height(290.0));
        let col = ui.group(hero, Layout::column().gap(10.0).grow(1.0));
        ui.text(col, &g.title, TextStyle::Title);
        let played = if g.played_ms >= 3_600_000 { alloc::format!("{} h played", g.played_ms / 3_600_000) } else if g.played_ms > 0 { alloc::format!("{} min played", g.played_ms / 60_000) } else { "Not played yet".into() };
        let runs = if g.runs == Runs::Here { "Plays here" } else { "Runs through Crossdress" };
        ui.text(col, &alloc::format!("{} · {runs} · {played}", info.system), TextStyle::Body);
        let row = ui.row(col);
        for (i, (label, _)) in self.big_actions(g).into_iter().enumerate() {
            let style = if b.action == Some(i) { ButtonStyle::Primary } else { ButtonStyle::Flat };
            self.button(ui, row, &label, style, Action::Big(i));
        }
        // The shelf: capsules around the selected one.
        let shelf = ui.group(root, Layout::row().gap(18.0).fill_width());
        ui.set_label(shelf, "Games");
        let first = at.saturating_sub(3);
        for (i, sg) in games.iter().enumerate().skip(first).take(8) {
            let info = Info::of_game(sg);
            let px = self.capsule(&info);
            let wrap = if i == at && b.action.is_none() { ui.card(shelf, Layout::column().padding(6.0)) } else { ui.group(shelf, Layout::column().padding(6.0)) };
            let img = ui.image(wrap, cover::CAPSULE.0, cover::CAPSULE.1, px);
            let scale = if i == at { 1.15 } else { 1.0 };
            ui.set_layout(img, Layout::default().width(CAPSULE_W * scale).height(CAPSULE_H * scale));
            ui.set_label(img, &sg.title);
        }
        ui.group(root, Layout::column().grow(1.0));
        ui.text(root, "A  Select     B  Back     Start  Leave Big Picture     ← →  Choose", TextStyle::Caption);
    }

    /// The games the person owns on Steam and Epic.
    fn owned_page(&mut self, ui: &mut Ui) {
        let body = self.body(ui);
        let q = self.query(ui);
        let games: Vec<stores::Owned> = self.owned.iter().filter(|o| Self::matches(&q, &o.title, o.shop.name())).cloned().collect();
        let count = |shop| self.owned.iter().filter(|o| o.shop == shop).count();
        Self::heading(ui, body, "Steam & Epic", &alloc::format!("{} on Steam · {} on Epic", count(stores::Shop::Steam), count(stores::Shop::Epic)));
        let row = ui.group(body, Layout::row().gap(14.0).fill_width());
        let steam = ui.card(row, Layout::column().gap(8.0).padding(14.0).grow(1.0));
        ui.text(steam, "Steam", TextStyle::Heading);
        match self.steam_id {
            Some(id) => { ui.text(steam, &alloc::format!("Account {id}"), TextStyle::Body); }
            None => { ui.paragraph(steam, "Your games and play time, from Steam's Web API with your own key (steamcommunity.com/dev/apikey) kept in Settings → Keychain as steampowered.com."); }
        }
        let b = ui.row(steam);
        if self.steam_id.is_some() {
            self.button(ui, b, "Refresh", ButtonStyle::Normal, Action::SteamRefresh);
            self.button(ui, b, "Change…", ButtonStyle::Flat, Action::SteamConnect);
        } else { self.button(ui, b, "Connect Steam…", ButtonStyle::Primary, Action::SteamConnect); }
        let epic = ui.card(row, Layout::column().gap(8.0).padding(14.0).grow(1.0));
        ui.text(epic, "Epic Games", TextStyle::Heading);
        ui.paragraph(epic, "Epic offers no library API: pick the list Legendary makes (legendary list --json) or Heroic's legendary_library.json.");
        let b = ui.row(epic);
        self.button(ui, b, "Import Epic Library…", ButtonStyle::Normal, Action::EpicImport);
        if !self.owned_words.is_empty() { ui.text(body, &self.owned_words, TextStyle::Caption); }
        if games.is_empty() {
            if !self.owned.is_empty() { ui.paragraph(body, "No owned game matches the search."); }
            return;
        }
        ui.text(body, "These run through Crossdress; Sexton, its gaming layer, is coming.", TextStyle::Caption);
        let rows: Vec<Vec<String>> = games.iter().map(|o| vec![o.title.clone(), o.shop.name().into(), o.played()]).collect();
        let list = ui.list_with(body, Box::new(Rows(rows)), vec![weft::Column::new("Game", 360.0), weft::Column::new("Store", 90.0), weft::Column::new("Play time", 120.0).right()]);
        ui.set_layout(list, Layout::default().fill_width().height((games.len().min(18) as f32 + 1.0) * ui.theme().row_height() + 8.0));
        ui.set_label(list, "Games owned on Steam and Epic");
    }

    /// Games from the person's other devices (through Leeloo Passport), ready to graft.
    fn elsewhere_card(&mut self, ui: &mut Ui, body: Id) {
        if self.elsewhere.games.is_empty() { return; }
        let card = ui.card(body, Layout::column().gap(8.0).padding(14.0).fill_width());
        ui.text(card, "From your other devices", TextStyle::Heading);
        ui.text(card, "Synced through Leeloo Passport, end to end. Grafting one brings its mods and settings too.", TextStyle::Caption);
        for g in self.elsewhere.games.clone() {
            let row = ui.row(card);
            let n = self.elsewhere.mods_of(&g.id).count();
            let mods = match n { 0 => String::new(), 1 => " · 1 mod".into(), n => alloc::format!(" · {n} mods") };
            let t = ui.text(row, &alloc::format!("{} · {}{mods}", g.title, if g.version.is_empty() { g.repo.clone() } else { g.version.clone() }), TextStyle::Body);
            ui.set_layout(t, Layout::default().grow(1.0));
            self.button(ui, row, "Graft", ButtonStyle::Primary, Action::GraftElsewhere(g.id.clone()));
            self.button(ui, row, "Forget", ButtonStyle::Flat, Action::Forget(g.id.clone()));
        }
    }

    /// The game's saves in the cloud, under its backups.
    fn cloud_saves(&mut self, ui: &mut Ui, card: Id, id: &str) {
        let Some(store) = self.cloud.store.clone() else {
            let row = ui.row(card);
            let t = ui.text(row, "Cloud saves are off. Keep sealed copies in your own GitHub repository or WebDAV folder:", TextStyle::Caption);
            ui.set_layout(t, Layout::default().grow(1.0));
            self.button(ui, row, "Set Up Cloud Saves…", ButtonStyle::Flat, Action::CloudSetup);
            return;
        };
        ui.text(card, "In the cloud", TextStyle::Heading);
        ui.text(card, &alloc::format!("{} · sealed on this device first{}", store.words(), if self.cloud.auto { " · new backups go up on their own" } else { "" }), TextStyle::Caption);
        if !self.cloud_words.is_empty() { ui.text(card, &self.cloud_words, TextStyle::Caption); }
        match &self.cloud_list {
            None => { ui.text(card, "Not read yet.", TextStyle::Body); }
            Some(list) => {
                let mine: Vec<cloud::Entry> = list.iter().filter(|e| e.game == id).take(8).cloned().collect();
                if mine.is_empty() { ui.text(card, "No saves of this game in the cloud yet.", TextStyle::Body); }
                for e in mine {
                    let row = ui.row(card);
                    let b = Backup { name: e.name.clone(), size: e.size };
                    let here = if self.backups.iter().any(|x| x.name == e.name) { " · also on this device" } else { "" };
                    let t = ui.text(row, &alloc::format!("{} · {}{here}", b.when(), library::size(e.size)), TextStyle::Body);
                    ui.set_layout(t, Layout::default().grow(1.0));
                    self.button(ui, row, "Download", ButtonStyle::Flat, Action::CloudDownload(e.name.clone()));
                }
            }
        }
        let row = ui.row(card);
        if !self.backups.is_empty() { self.button(ui, row, "Upload to Cloud", ButtonStyle::Normal, Action::CloudUpload); }
        self.button(ui, row, "Check Cloud", ButtonStyle::Flat, Action::CloudRefresh);
    }

    /// The Storage page's cloud card: where saves go, on their own or not.
    fn cloud_card(&mut self, ui: &mut Ui, body: Id) {
        let card = ui.card(body, Layout::column().gap(8.0).padding(14.0).fill_width());
        ui.text(card, "Cloud Saves", TextStyle::Heading);
        let row = ui.row(card);
        let words = match &self.cloud.store {
            Some(st) => alloc::format!("{} · each backup is sealed on this device with a key Leeloo keeps, so the storage only holds ciphertext. Sign-in: {}.", st.words(), st.key_help()),
            None => "Off. Keep sealed copies of your save backups in storage you own: a GitHub repository (best private) or a WebDAV folder (Nextcloud, ownCloud, a NAS).".into(),
        };
        let t = ui.paragraph(row, &words);
        ui.set_layout(t, Layout::default().grow(1.0));
        self.button(ui, row, if self.cloud.store.is_some() { "Change…" } else { "Set Up…" }, ButtonStyle::Normal, Action::CloudSetup);
        if self.cloud.store.is_some() {
            let sw = ui.switch(card, "Upload new backups on their own", self.cloud.auto);
            self.cloud_switch = Some(sw);
            if !self.cloud_words.is_empty() { ui.text(card, &self.cloud_words, TextStyle::Caption); }
        }
    }

    /// Storage: how much room each game takes, largest first, with its folder and Prune.
    fn storage_page(&mut self, ui: &mut Ui) {
        let body = self.body(ui);
        let Some(rooms) = self.rooms.clone() else {
            Self::heading(ui, body, "Storage", "Measuring…");
            self.cloud_card(ui, body);
            return;
        };
        let total: u64 = rooms.iter().map(|r| r.total()).sum();
        Self::heading(ui, body, "Storage", &alloc::format!("{} in {} games", library::size(total), rooms.len()));
        self.cloud_card(ui, body);
        if rooms.is_empty() { ui.paragraph(body, "Games Sexport grafts, and their save backups, show here with the room they take."); return; }
        for r in &rooms {
            let row = ui.card(body, Layout::row().gap(12.0).padding(12.0).fill_width());
            let col = ui.group(row, Layout::column().gap(4.0).grow(1.0));
            ui.text(col, &r.title, TextStyle::Heading);
            let mods = if r.mods > 0 { alloc::format!(" (mods {})", library::size(r.mods)) } else { String::new() };
            ui.text(col, &alloc::format!("Game files {}{mods} · save backups {}", library::size(r.files), library::size(r.backups)), TextStyle::Caption);
            let share = if total > 0 { r.total() as f32 / total as f32 } else { 0.0 };
            let bar = ui.progress(col, Some(share));
            ui.set_layout(bar, Layout::default().fill_width());
            ui.set_label(bar, &alloc::format!("{} of all the room games take", r.title));
            let size = ui.text(row, &library::size(r.total()), TextStyle::Heading);
            ui.set_layout(size, Layout::default().width(90.0));
            self.button(ui, row, "Show Files", ButtonStyle::Flat, Action::Folder(r.id.clone()));
            self.button(ui, row, "Prune…", ButtonStyle::Flat, Action::Prune(r.id.clone()));
        }
    }

    /// A game's mods: the ones grafted (on/off, update, prune), then what its
    /// Thunderstore community offers, and GitHub or any address for the rest.
    fn mods_page(&mut self, ui: &mut Ui, id: &str) {
        let Some(g) = self.library.get(id).cloned() else { self.page = Page::Library; return self.library_page(ui) };
        let home = mods::home(id);
        let body = self.body(ui);
        let mine: Vec<mods::Mod> = self.library.mods_of(id).cloned().collect();
        let on = mine.iter().filter(|m| m.enabled).count();
        Self::heading(ui, body, &alloc::format!("Mods · {}", g.title), &match mine.len() {
            0 => alloc::format!("No mods yet · they go in {}", disk_join(&g.folder(), home.folder)),
            n => alloc::format!("{n} grafted, {on} on · in {}", disk_join(&g.folder(), home.folder)),
        });
        let row = ui.row(body);
        self.button(ui, row, "‹ Back", ButtonStyle::Flat, Action::Open(id.into()));
        self.button(ui, row, "Add a Mod…", ButtonStyle::Normal, Action::AddMod);
        if !mine.is_empty() { self.button(ui, row, "Update All", ButtonStyle::Flat, Action::UpdateAllMods); }
        if !home.kinds.is_empty() {
            ui.text(body, &alloc::format!("{} loads {} files as mods. Switching a mod off renames its files so the game skips them.", g.title, home.kinds.join(" and ")), TextStyle::Caption);
        }
        // Grafted mods.
        if !mine.is_empty() {
            let card = ui.card(body, Layout::column().gap(10.0).padding(14.0).fill_width());
            ui.text(card, "Grafted", TextStyle::Heading);
            for m in &mine {
                let r = ui.group(card, Layout::row().gap(12.0).fill_width());
                let col = ui.group(r, Layout::column().gap(2.0).grow(1.0));
                ui.text(col, &m.title, TextStyle::Body);
                let mut cap = alloc::format!("{} · {} · {}", if m.version.is_empty() { "—" } else { &m.version }, m.source.site(), library::size(m.size));
                if m.checked == library::Checked::Unchecked { cap.push_str(" · no checksum offered"); }
                if m.files.len() > 1 { cap.push_str(&alloc::format!(" · {} files", m.files.len())); }
                ui.text(col, &cap, TextStyle::Caption);
                let mk = job::mod_job_id(id, &m.key);
                if let Some(j) = self.queue.for_game(&mk).filter(|j| !j.is_finished()) {
                    let bar = ui.progress(col, j.fraction());
                    ui.set_layout(bar, Layout::default().fill_width());
                    let words = ui.text(col, &j.words(), TextStyle::Caption);
                    self.progress.push((mk, bar, words));
                }
                let sw = ui.switch(r, "On", m.enabled);
                ui.set_label(sw, &alloc::format!("{} on", m.title));
                self.mod_switches.push((sw, m.key.clone()));
                if !matches!(m.source, mods::Source::Url(_)) { self.button(ui, r, "Update", ButtonStyle::Flat, Action::UpdateMod(m.key.clone())); }
                self.button(ui, r, "Prune…", ButtonStyle::Flat, Action::PruneMod(m.key.clone()));
            }
        }
        let sites = mods::sites(id);
        if sites.is_empty() {
            let card = ui.card(body, Layout::column().gap(10.0).padding(14.0).fill_width());
            ui.text(card, "Find more", TextStyle::Heading);
            ui.paragraph(card, "No mod site Sexport knows has a section for this game. Add a Mod takes a link to a mod on GameBanana, Nexus Mods, Thunderstore or GitHub, a Nexus Mods \"Mod Manager Download\" (nxm://) link, or any https address of a mod file.");
            return;
        }
        for site in sites { self.site_card(ui, body, id, &site, &mine); }
    }

    /// One mod site's list on a game's Mods page.
    fn site_card(&mut self, ui: &mut Ui, body: Id, id: &str, site: &mods::Site, mine: &[mods::Mod]) {
        let card = ui.card(body, Layout::column().gap(10.0).padding(14.0).fill_width());
        let head = ui.group(card, Layout::row().gap(10.0).fill_width());
        let t = ui.text(head, site.name(), TextStyle::Heading);
        ui.set_layout(t, Layout::default().grow(1.0));
        if self.mod_search.is_none() {
            let f = ui.field(head, &self.mod_query, "Search mods");
            ui.set_layout(f, Layout::default().width(230.0));
            ui.set_label(f, "Search mods");
            self.mod_search = Some(f);
        }
        let note = match site {
            mods::Site::Thunderstore(_) => "Thunderstore lists no checksums, so these come over a secure connection only. Mods a mod needs are grafted with it.",
            mods::Site::GameBanana(_) => "GameBanana's newest mods for this game. It lists no SHA-256, so these come over a secure connection only; files with programs in them are never picked.",
        };
        ui.text(card, &alloc::format!("{} · {note}", site.page()), TextStyle::Caption);
        let lid = job::list_job_id(id, site);
        let Some(list) = self.mod_lists.get(&lid).cloned() else {
            match self.queue.for_game(&lid).cloned() {
                Some(j) if matches!(j.step, Step::Failed(_)) => {
                    ui.text(card, &j.words(), TextStyle::Body);
                    self.button(ui, card, "Try Again", ButtonStyle::Normal, Action::LoadMods(id.into()));
                }
                _ => { ui.text(card, &alloc::format!("Loading {}'s mods…", site.name()), TextStyle::Body); }
            }
            return;
        };
        let q = self.mod_query.trim().to_lowercase();
        let found = mods::search(&list, &q);
        if found.is_empty() { ui.text(card, "No mod matches your search.", TextStyle::Body); return; }
        let shown = found.len().min(60);
        if found.len() > shown { ui.text(card, &alloc::format!("The {shown} most downloaded of {} · search to find others", found.len()), TextStyle::Caption); }
        for p in found.into_iter().take(shown) {
            let r = ui.group(card, Layout::row().gap(12.0).fill_width());
            let col = ui.group(r, Layout::column().gap(2.0).grow(1.0));
            ui.text(col, &p.title(), TextStyle::Body);
            let ver = if p.version.is_empty() { String::new() } else { alloc::format!("{} · ", p.version) };
            let count = match site { mods::Site::Thunderstore(_) => alloc::format!("{} downloads", p.downloads), mods::Site::GameBanana(_) => alloc::format!("{} views · {} likes", p.downloads, p.rating) };
            ui.text(col, &alloc::format!("by {} · {ver}{count} · updated {}", p.owner, p.updated), TextStyle::Caption);
            if !p.description.is_empty() { let d = ui.text(col, &short(&p.description, 140), TextStyle::Caption); ui.set_layout(d, Layout::default().fill_width()); }
            let key = mods::key_for(&p.source);
            let jid = job::mod_job_id(id, &key);
            if let Some(j) = self.queue.for_game(&jid).filter(|j| !j.is_finished()) {
                let c = ui.group(r, Layout::column().gap(2.0).width(160.0));
                let bar = ui.progress(c, j.fraction());
                ui.set_layout(bar, Layout::default().fill_width());
                let words = ui.text(c, &j.words(), TextStyle::Caption);
                self.progress.push((jid, bar, words));
                continue;
            }
            let have = mine.iter().find(|m| m.key == key);
            match (have, site) {
                (Some(m), mods::Site::Thunderstore(_)) if m.version == p.version => { let b = ui.button(r, "Grafted"); ui.set_enabled(b, false); }
                (Some(_), mods::Site::GameBanana(_)) => { let b = ui.button(r, "Grafted"); ui.set_enabled(b, false); }
                (Some(_), _) => { self.button(ui, r, "Update", ButtonStyle::Normal, Action::UpdateMod(key)); }
                (None, mods::Site::Thunderstore(_)) => { self.button(ui, r, "Graft", ButtonStyle::Primary, Action::GraftMod(p.full_name.clone())); }
                (None, mods::Site::GameBanana(_)) => { self.button(ui, r, "Graft", ButtonStyle::Primary, Action::GraftLink(p.source.page())); }
            }
        }
    }

    fn status_line(&self, ui: &mut Ui) {
        let text = match self.queue.active() {
            Some(j) => alloc::format!("Downloading {}: {}", j.title, j.words()),
            None if !self.note.is_empty() => self.note.clone(),
            None => alloc::format!("{} games", self.library.games.len()),
        };
        ui.set_text(self.status, &text);
    }

    /// The downloads moved on: progress bars and words change in place; a finished
    /// step builds the page again.
    pub fn jobs_changed(&mut self, ui: &mut Ui, rebuild: bool) {
        if rebuild { return self.refresh(ui); }
        for (id, bar, words) in &self.progress {
            if let Some(j) = self.queue.for_game(id) {
                if let Some(f) = j.fraction() { ui.set_value(*bar, f); }
                ui.set_text(*words, &j.words());
            }
        }
        self.status_line(ui);
    }

    /// What Verify found for `id`.
    pub fn set_verify(&mut self, ui: &mut Ui, id: &str, r: Result<Report, String>) {
        let msg = match &r { Ok(r) => r.words(), Err(e) => e.clone() };
        self.verified.insert(id.into(), r);
        if self.page == Page::Game(id.into()) { self.refresh(ui); }
        self.say(ui, &msg);
    }
    /// The Storage page's measures.
    /// The owned games (None: unchanged) and what fetching said.
    pub fn set_owned(&mut self, ui: &mut Ui, list: Option<Vec<stores::Owned>>, words: &str) {
        if let Some(l) = list { self.owned = l; }
        self.owned_words = words.into();
        if self.page == Page::Owned { self.refresh(ui); }
    }
    /// The cloud's save list (None: unknown) and what it last said.
    pub fn set_cloud(&mut self, ui: &mut Ui, list: Option<Vec<cloud::Entry>>, words: &str) {
        if list.is_some() { self.cloud_list = list; }
        self.cloud_words = words.into();
        if matches!(self.page, Page::Game(_) | Page::Storage) { self.refresh(ui); }
    }
    pub fn set_room(&mut self, ui: &mut Ui, rooms: Vec<Room>) {
        self.rooms = Some(rooms);
        if self.page == Page::Storage { self.refresh(ui); }
    }
    pub fn set_backups(&mut self, ui: &mut Ui, list: Vec<Backup>) {
        if list != self.backups { self.backups = list; if matches!(self.page, Page::Game(_)) { self.refresh(ui); } }
    }

    /// The window changed size: the grid may fit another column.
    pub fn resized(&mut self, ui: &mut Ui) {
        let c = self.columns(ui);
        if c != self.cols { self.cols = c; self.refresh(ui); }
    }

    pub fn open(&mut self, ui: &mut Ui, page: Page) -> Vec<Do> {
        if page != self.page {
            // A new page starts at its top: a fresh scroll view in the split's place.
            if let Some(pane) = ui.parent(self.main) {
                ui.remove(self.main);
                self.main = ui.scroll(pane);
                ui.set_layout(self.main, Layout::column().fill());
            }
        }
        self.page = page;
        self.backups.clear();
        self.note.clear();
        self.refresh(ui);
        match &self.page {
            Page::Game(id) if self.library.get(id).is_some_and(|g| !g.is_system()) => vec![Do::Opened(id.clone())],
            Page::Mods(id) => self.load_mods(id),
            Page::Storage => { self.rooms = None; vec![Do::Storage] }
            _ => Vec::new(),
        }
    }

    fn game_id(&self) -> Option<String> { match &self.page { Page::Game(id) | Page::Mods(id) => Some(id.clone()), _ => None } }

    /// Asks for the game's Thunderstore list unless it is here or on its way.
    fn load_mods(&self, id: &str) -> Vec<Do> {
        let missing = mods::sites(id).iter().any(|s| { let l = job::list_job_id(id, s); !self.mod_lists.contains_key(&l) && !self.queue.busy(&l) });
        if missing { vec![Do::LoadMods(id.into())] } else { Vec::new() }
    }

    /// The mod `key` of the open game's page.
    fn mod_of(&self, key: &str) -> Option<(String, mods::Mod)> {
        let g = self.game_id()?;
        let m = self.library.mods_of(&g).find(|m| m.key == key)?.clone();
        Some((g, m))
    }

    fn update_mod(&self, game: &str, key: &str) -> Vec<Do> { vec![Do::UpdateMod { game: game.into(), key: key.into() }] }

    fn selected_backup(&self, ui: &Ui) -> Option<String> {
        let row = self.backup_list.and_then(|l| ui.selected_row(l))?;
        self.backups.get(row).map(|b| b.name.clone())
    }

    fn graft(&mut self, id: &str) -> Vec<Do> {
        if let Some(p) = catalog::PORTS.iter().find(|p| p.id == id) { return vec![Do::Graft { id: p.id.into(), title: p.title.into(), repo: p.repo.into() }]; }
        if let Some(j) = self.queue.for_game(id) { return vec![Do::Graft { id: j.id.clone(), title: j.title.clone(), repo: j.repo.clone() }]; }
        if let Some(g) = self.library.get(id).filter(|g| !g.repo.is_empty()) { return vec![Do::Graft { id: g.id.clone(), title: g.title.clone(), repo: g.repo.clone() }]; }
        Vec::new()
    }

    fn act(&mut self, ui: &mut Ui, a: Action) -> Vec<Do> {
        match a {
            Action::Nav(p) => self.open(ui, p),
            Action::Open(id) => self.open(ui, Page::Game(id)),
            Action::Play(id) => match self.library.get(&id) {
                Some(g) if g.runs == Runs::Here => vec![Do::Play(id)],
                Some(_) => { ui.message("Not yet", "This game's download is a Linux build. It will play once Crossdress, SexOS's Linux layer, carries games: that needs Vulkan graphics first, which is being built now. Its files and saves are ready.", &["OK"], 0, 0); Vec::new() }
                None => Vec::new(),
            },
            Action::Graft(id) | Action::Retry(id) => self.graft(&id),
            Action::Update(id) => vec![Do::Update(id)],
            Action::Cancel(id) => vec![Do::Cancel(id)],
            Action::Prune(id) => {
                let title = self.library.get(&id).map_or(id.clone(), |g| g.title.clone());
                let d = ui.message(&alloc::format!("Prune {title}?"), "Its files are removed. Its saves are backed up first and stay in Sexport's backups, so grafting it again brings them back.", &["Prune", "Cancel"], 1, 1);
                self.asking_prune = Some((d, id));
                Vec::new()
            }
            Action::Backup(id) => vec![Do::Backup(id)],
            Action::Restore => {
                let (Some(id), Some(b)) = (self.game_id(), self.selected_backup(ui)) else { return Vec::new() };
                let when = self.backups.iter().find(|x| x.name == b).map(|x| x.when()).unwrap_or_default();
                let d = ui.message("Restore these saves?", &alloc::format!("The saves from {when} replace the ones there now. Those are backed up first."), &["Restore", "Cancel"], 1, 1);
                self.asking_restore = Some((d, id, b));
                Vec::new()
            }
            Action::Export => match (self.game_id(), self.selected_backup(ui)) { (Some(id), Some(backup)) => vec![Do::Export { id, backup }], _ => Vec::new() },
            Action::Import(id) => vec![Do::Import(id)],
            Action::Cover(id) => vec![Do::Cover(id)],
            Action::Folder(id) => vec![Do::Folder(id)],
            Action::Mods(id) => self.open(ui, Page::Mods(id)),
            Action::LoadMods(id) => vec![Do::LoadMods(id)],
            Action::GraftMod(package) => match self.game_id() { Some(game) => vec![Do::GraftMod { game, package }], None => Vec::new() },
            Action::GraftLink(link) => match self.game_id() { Some(game) => vec![Do::AddMod { game, link }], None => Vec::new() },
            Action::AddMod => {
                let Some(g) = self.game_id() else { return Vec::new() };
                self.asking_mod_link = Some((ui.prompt("Add a Mod", "A link to the mod on GameBanana, Nexus Mods, Thunderstore or GitHub, a Nexus Mods \"Mod Manager Download\" (nxm://) link, a GitHub owner/name, or the https address of the mod's file:", ""), g));
                Vec::new()
            }
            Action::UpdateMod(key) => match self.mod_of(&key) { Some((g, m)) => self.update_mod(&g, &m.key), None => Vec::new() },
            Action::UpdateAllMods => {
                let Some(g) = self.game_id() else { return Vec::new() };
                self.library.mods_of(&g).filter(|m| !matches!(m.source, mods::Source::Url(_))).map(|m| Do::UpdateMod { game: g.clone(), key: m.key.clone() }).collect()
            }
            Action::PruneMod(key) => {
                let Some((g, m)) = self.mod_of(&key) else { return Vec::new() };
                let needed: Vec<String> = self.library.mods_of(&g).filter(|o| o.needs.contains(&m.key)).map(|o| o.title.clone()).collect();
                let why = if needed.is_empty() { "Its files are removed from the game's mods folder.".to_string() } else { alloc::format!("Its files are removed from the game's mods folder. {} need it.", needed.join(", ")) };
                let d = ui.message(&alloc::format!("Prune {}?", m.title), &why, &["Prune", "Cancel"], 1, 1);
                self.asking_mod_prune = Some((d, g, key));
                Vec::new()
            }
            Action::UpdateAll => vec![Do::UpdateAll],
            Action::Filter(sh) => { self.shelf = sh; self.refresh(ui); Vec::new() }
            Action::Verify(id) => vec![Do::Verify(id)],
            Action::Repair(id) => vec![Do::Repair(id)],
            Action::Args(id) => {
                let now = self.library.get(&id).map(|g| g.prefs.args.clone()).unwrap_or_default();
                self.asking_args = Some((ui.prompt("Launch Options", "Words given to the game when it starts, as its documentation lists them (for example --no-intro):", &now), id));
                Vec::new()
            }
            Action::Collections(id) => {
                let now = self.library.get(&id).map(|g| g.prefs.collections.join(", ")).unwrap_or_default();
                self.asking_collections = Some((ui.prompt("Collections", "The collections this game is in, separated by commas. A new name makes a new collection:", &now), id));
                Vec::new()
            }
            Action::CloudSetup => {
                let now = self.cloud.store.as_ref().map(|s| s.to_text()).unwrap_or_default();
                self.asking_cloud = Some(ui.prompt("Cloud Saves", "Where sealed save backups go: github:owner/name (optionally @branch and /folder) for a GitHub repository, or the https address of a WebDAV folder. Leave it empty to stop. The sign-in comes from Settings → Keychain.", &now));
                Vec::new()
            }
            Action::CloudRefresh => vec![Do::CloudRefresh],
            Action::GraftElsewhere(id) => vec![Do::GraftElsewhere(id)],
            Action::SteamConnect => {
                let now = self.steam_id.map(|n| n.to_string()).unwrap_or_default();
                self.asking_steam = Some(ui.prompt("Connect Steam", "Your Steam profile's address (steamcommunity.com/id/… or /profiles/…), its custom name, or your SteamID64:", &now));
                Vec::new()
            }
            Action::SteamRefresh => vec![Do::SteamRefresh],
            Action::Big(i) => { if let Some(b) = self.big.as_mut() { b.action = Some(i); } self.pad(ui, Pad::A) }
            Action::EpicImport => vec![Do::EpicImport],
            Action::Forget(id) => vec![Do::Forget(id)],
            Action::CloudUpload => match (self.game_id(), self.selected_backup(ui)) { (Some(id), Some(backup)) => vec![Do::CloudUpload { id, backup }], _ => Vec::new() },
            Action::CloudDownload(name) => match self.game_id() { Some(id) => vec![Do::CloudDownload { id, name }], None => Vec::new() },
            Action::Add => { self.asking_repo = Some(ui.prompt("Add a Game from GitHub", "The project's GitHub address or owner/name, for example Zelda64Recomp/Zelda64Recomp:", "")); Vec::new() }
        }
    }

    fn command(&mut self, ui: &mut Ui, c: &str) -> Vec<Do> {
        let id = self.game_id();
        match (c, id) {
            ("sexport.library", _) => self.open(ui, Page::Library),
            ("sexport.catalog", _) => self.open(ui, Page::Catalog),
            ("sexport.downloads", _) => self.open(ui, Page::Downloads),
            ("sexport.storage", _) => self.open(ui, Page::Storage),
            ("sexport.bigpicture", _) => { self.set_big(ui, true); Vec::new() }
            ("sexport.big.up", _) => self.pad(ui, Pad::Up),
            ("sexport.big.down", _) => self.pad(ui, Pad::Down),
            ("sexport.big.left", _) => self.pad(ui, Pad::Left),
            ("sexport.big.right", _) => self.pad(ui, Pad::Right),
            ("sexport.big.a", _) => self.pad(ui, Pad::A),
            ("sexport.big.b", _) => self.pad(ui, Pad::B),
            ("sexport.big.start", _) => self.pad(ui, Pad::Start),
            ("sexport.owned", _) => self.open(ui, Page::Owned),
            ("sexport.updateall", _) => vec![Do::UpdateAll],
            ("sexport.verify", Some(id)) => vec![Do::Verify(id)],
            ("sexport.find", _) => { ui.focus(Some(self.search)); Vec::new() }
            ("sexport.add", _) => self.act(ui, Action::Add),
            ("sexport.quit", _) => vec![Do::Quit],
            ("sexport.about", _) => { ui.message("About Sexport", "Sexport is the SexOS game launcher: your games in one library, native PC ports of console games from their developers' GitHub releases, every download checked by SHA-256, and your saves backed up.\n\nNo game data is ever downloaded: ports ask for your own copy of the original game.", &["OK"], 0, 0); Vec::new() }
            ("sexport.import", Some(id)) => vec![Do::Import(id)],
            ("sexport.import", None) => { self.note = "Open a game's page to import a save backup for it".into(); self.status_line(ui); Vec::new() }
            ("sexport.play", Some(id)) => self.act(ui, Action::Play(id)),
            ("sexport.update", Some(id)) => self.act(ui, Action::Update(id)),
            ("sexport.backup", Some(id)) => vec![Do::Backup(id)],
            ("sexport.favourite", Some(id)) => self.toggle_favourite(ui, &id),
            ("sexport.cover", Some(id)) => vec![Do::Cover(id)],
            ("sexport.folder", Some(id)) => vec![Do::Folder(id)],
            ("sexport.prune", Some(id)) if self.library.get(&id).is_some_and(|g| !g.is_system()) => self.act(ui, Action::Prune(id)),
            _ => Vec::new(),
        }
    }

    fn toggle_favourite(&mut self, ui: &mut Ui, id: &str) -> Vec<Do> {
        let Some(g) = self.library.get_mut(id) else { return Vec::new() };
        g.favourite = !g.favourite;
        self.refresh(ui);
        vec![Do::SaveLibrary]
    }

    /// Acts on what the person did; returns what the program must do.
    pub fn on(&mut self, ui: &mut Ui, r: &Response) -> Vec<Do> {
        match r {
            Response::Clicked(id) => {
                if let Some((_, page)) = self.nav.iter().find(|(b, _)| b == id) { let p = page.clone(); return self.open(ui, p); }
                match self.actions.iter().find(|(b, _)| b == id).map(|(_, a)| a.clone()) { Some(a) => self.act(ui, a), None => Vec::new() }
            }
            Response::Toggled(id, on) if Some(*id) == self.fav => {
                let Some(gid) = self.game_id() else { return Vec::new() };
                if let Some(g) = self.library.get_mut(&gid) { g.favourite = *on; }
                ui.commands.set_checked("sexport.favourite", *on);
                self.fill_side(ui);
                vec![Do::SaveLibrary]
            }
            Response::Toggled(id, on) if Some(*id) == self.cloud_switch => vec![Do::CloudAuto(*on)],
            Response::Toggled(id, on) if Some(*id) == self.fullscreen_switch => {
                let Some(gid) = self.game_id() else { return Vec::new() };
                if let Some(g) = self.library.get_mut(&gid) { g.prefs.fullscreen = *on; }
                vec![Do::SaveLibrary]
            }
            Response::Toggled(id, on) if self.mod_switches.iter().any(|(s, _)| s == id) => {
                let key = self.mod_switches.iter().find(|(s, _)| s == id).map(|(_, k)| k.clone()).unwrap_or_default();
                match self.game_id() { Some(game) => vec![Do::ToggleMod { game, key, on: *on }], None => Vec::new() }
            }
            Response::Changed(id) if Some(*id) == self.mod_search => {
                self.mod_query = ui.text_of(*id).to_string();
                self.refresh(ui);
                if let Some(f) = self.mod_search { ui.focus(Some(f)); }
                Vec::new()
            }
            Response::Changed(id) if *id == self.search => {
                if matches!(self.page, Page::Game(_) | Page::Mods(_) | Page::Downloads) { self.page = Page::Library; }
                self.refresh(ui);
                ui.focus(Some(self.search));
                Vec::new()
            }
            Response::Selected(id) if *id == self.side => {
                let Some(gid) = ui.selected_row(self.side).and_then(|r| self.side_ids.get(r)).cloned() else { return Vec::new() };
                if self.page == Page::Game(gid.clone()) { return Vec::new(); }
                let out = self.open(ui, Page::Game(gid));
                ui.focus(Some(self.side));
                out
            }
            Response::Activated(id, _) if *id == self.side => match self.game_id() { Some(g) => self.act(ui, Action::Play(g)), None => Vec::new() },
            Response::Command(c) => self.command(ui, c),
            Response::Dialog(d, v) => {
                if self.asking_repo == Some(*d) {
                    self.asking_repo = None;
                    let DialogValue::Text(t) = v else { return Vec::new() };
                    let Some(repo) = crate::release::repo_of(t) else {
                        ui.message("That isn't a GitHub project", "Give its address (https://github.com/owner/name) or owner/name.", &["OK"], 0, 0);
                        return Vec::new();
                    };
                    if let Some(p) = catalog::PORTS.iter().find(|p| p.repo.eq_ignore_ascii_case(&repo)) { return self.graft(p.id); }
                    if let Some(g) = self.library.games.iter().find(|g| g.repo.eq_ignore_ascii_case(&repo)) { let id = g.id.clone(); return self.open(ui, Page::Game(id)); }
                    let id = id_for_repo(&repo, |c| self.library.get(c).is_some() || catalog::find(c).is_some() || self.queue.for_game(c).is_some());
                    let title = repo.rsplit('/').next().unwrap_or(&repo).to_string();
                    return vec![Do::Graft { id, title, repo }];
                }
                if let Some((dd, game)) = self.asking_mod_link.take() {
                    if dd != *d { self.asking_mod_link = Some((dd, game)); }
                    else {
                        let DialogValue::Text(t) = v else { return Vec::new() };
                        if mods::parse_link(t).is_none() {
                            ui.message("Sexport can't use that link", "Give a link to a mod on GameBanana, Nexus Mods, Thunderstore or GitHub, an nxm:// link, owner/name, or an https address of a mod file. Plain http isn't used: anyone on the way could change the file.", &["OK"], 0, 0);
                            return Vec::new();
                        }
                        return vec![Do::AddMod { game, link: t.trim().into() }];
                    }
                }
                if let Some(dd) = self.asking_steam.take() {
                    if dd != *d { self.asking_steam = Some(dd); }
                    else {
                        let DialogValue::Text(t) = v else { return Vec::new() };
                        return match stores::SteamAccount::from_text(t) {
                            Ok(a) => vec![Do::SteamConnect(a)],
                            Err(e) => { ui.message("Sexport can't find that account", &e, &["OK"], 0, 0); Vec::new() }
                        };
                    }
                }
                if let Some(dd) = self.asking_cloud.take() {
                    if dd != *d { self.asking_cloud = Some(dd); }
                    else {
                        let DialogValue::Text(t) = v else { return Vec::new() };
                        if t.trim().is_empty() { return vec![Do::CloudSetup(None)]; }
                        return match cloud::Store::from_text(t) {
                            Ok(st) => vec![Do::CloudSetup(Some(st))],
                            Err(e) => { ui.message("Sexport can't use that place", &e, &["OK"], 0, 0); Vec::new() }
                        };
                    }
                }
                if let Some((dd, id)) = self.asking_args.take() {
                    if dd != *d { self.asking_args = Some((dd, id)); }
                    else {
                        let DialogValue::Text(t) = v else { return Vec::new() };
                        let clean: String = t.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(400).collect();
                        if let Some(g) = self.library.get_mut(&id) { g.prefs.args = clean; }
                        self.refresh(ui);
                        return vec![Do::SaveLibrary];
                    }
                }
                if let Some((dd, id)) = self.asking_collections.take() {
                    if dd != *d { self.asking_collections = Some((dd, id)); }
                    else {
                        let DialogValue::Text(t) = v else { return Vec::new() };
                        let mut names: Vec<String> = Vec::new();
                        for n in t.split(',').filter_map(library::collection_name) { if !names.contains(&n) && names.len() < 16 { names.push(n); } }
                        if let Some(g) = self.library.get_mut(&id) { g.prefs.collections = names; }
                        // A shelf whose last game left it goes back to all games.
                        if let Shelf::Collection(c) = &self.shelf { if !self.library.games.iter().any(|g| g.in_collection(c)) { self.shelf = Shelf::All; } }
                        self.refresh(ui);
                        return vec![Do::SaveLibrary];
                    }
                }
                if let Some((dd, game, key)) = self.asking_mod_prune.take() {
                    if dd == *d { return if *v == DialogValue::Button(0) { vec![Do::PruneMod { game, key }] } else { Vec::new() }; }
                    self.asking_mod_prune = Some((dd, game, key));
                }
                if let Some((dd, id)) = self.asking_prune.take() {
                    if dd == *d { return if *v == DialogValue::Button(0) { vec![Do::Prune(id)] } else { Vec::new() }; }
                    self.asking_prune = Some((dd, id));
                }
                if let Some((dd, id, b)) = self.asking_restore.take() {
                    if dd == *d { return if *v == DialogValue::Button(0) { vec![Do::Restore { id, backup: b }] } else { Vec::new() }; }
                    self.asking_restore = Some((dd, id, b));
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// A note for the status bar (and a toast).
    pub fn say(&mut self, ui: &mut Ui, text: &str) {
        self.note = text.into();
        ui.toast(text, None, 3000);
        self.status_line(ui);
    }

    /// The question Sexport waits on an answer to, if any (gates and tests answer it).
    pub fn asking(&self) -> Option<DialogId> {
        self.asking_repo.or(self.asking_prune.as_ref().map(|a| a.0)).or(self.asking_restore.as_ref().map(|a| a.0))
            .or(self.asking_mod_link.as_ref().map(|a| a.0)).or(self.asking_mod_prune.as_ref().map(|a| a.0))
            .or(self.asking_args.as_ref().map(|a| a.0)).or(self.asking_collections.as_ref().map(|a| a.0)).or(self.asking_cloud).or(self.asking_steam)
    }
    /// The text of the status bar, for gates.
    pub fn status_text<'a>(&self, ui: &'a Ui) -> &'a str { ui.text_of(self.status) }
    /// The buttons on the page and what they do, for gates: (id, label).
    pub fn buttons(&self, ui: &Ui) -> Vec<(Id, String)> { self.actions.iter().map(|(b, _)| (*b, ui.text_of(*b).to_string())).collect() }
    /// The nav button for `page`.
    pub fn nav_button(&self, page: &Page) -> Option<Id> { self.nav.iter().find(|(_, p)| p == page).map(|(b, _)| *b) }
    pub fn games_in_side(&self) -> &[String] { &self.side_ids }
}
