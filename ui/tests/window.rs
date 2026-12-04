// SPDX-License-Identifier: GPL-3.0-only
//! Sexport's window on the host: the library grid, a game's page, the catalog, a
//! graft from start to finish over canned GitHub replies, saves, favourites, search.
use sexport_ui::app::{Do, Page, Sexport};
use sexport_ui::disk::{self, Disk, MemDisk};
use sexport_ui::job::{Job, Step, Want};
use sexport_ui::library::{self, Checked, Game, Library, Runs};
use sexport_ui::{saves, unpack, with_system_games};
use weft::input::{Button, Event, Key, Pointer, PointerKind};
use weft::{DialogValue, Response, Shortcut, Strings, Theme, Ui};

fn window() -> (Ui, Sexport) {
    let mut ui = Ui::new(1280, 2400, Theme::dark(), Strings::new("en"));
    let s = Sexport::build(&mut ui, with_system_games(Library::default()));
    (ui, s)
}

fn press(ui: &mut Ui, s: &mut Sexport, label: &str) -> Vec<Do> {
    ui.layout();
    let id = s.buttons(ui).into_iter().find(|(_, l)| l == label).unwrap_or_else(|| panic!("no button {label}: {:?}", s.buttons(ui))).0;
    click_id(ui, s, id)
}

fn click_id(ui: &mut Ui, s: &mut Sexport, id: weft::Id) -> Vec<Do> {
    ui.layout();
    let c = ui.rect(id).center();
    let mut rs = Vec::new();
    for kind in [PointerKind::Move, PointerKind::Down(Button::Left), PointerKind::Up(Button::Left)] { rs.extend(ui.handle(Event::Pointer(Pointer { x: c.x, y: c.y, kind }))); }
    rs.iter().flat_map(|r| s.on(ui, r)).collect()
}

fn feed(ui: &mut Ui, s: &mut Sexport, rs: Vec<Response>) -> Vec<Do> { rs.iter().flat_map(|r| s.on(ui, r)).collect() }

#[test]
fn the_library_starts_with_the_games_that_come_with_sexos() {
    let (mut ui, mut s) = window();
    assert_eq!(s.games_in_side(), ["driftspark", "velvet"]);
    assert_eq!(s.status_text(&ui), "2 games");
    // Play on a card asks the program to start the game.
    assert_eq!(press(&mut ui, &mut s, "Driftspark"), vec![]);
    assert_eq!(s.page, Page::Game("driftspark".into()));
    assert!(matches!(press(&mut ui, &mut s, "▶  Play").as_slice(), [Do::Play(id)] if id == "driftspark"));
    // The library page has a Play button per runnable game.
    let lib = s.nav_button(&Page::Library).unwrap();
    click_id(&mut ui, &mut s, lib);
    assert_eq!(s.buttons(&ui).iter().filter(|(_, l)| l == "Play").count(), 2);
    assert!(ui.paint(&mut vec![0u32; 1280 * 2400]).is_some());
}

#[test]
fn the_catalog_grafts_a_port_and_the_side_list_opens_pages() {
    let (mut ui, mut s) = window();
    let cat = s.nav_button(&Page::Catalog).unwrap();
    click_id(&mut ui, &mut s, cat);
    let grafts = s.buttons(&ui).iter().filter(|(_, l)| l == "Graft").count();
    assert_eq!(grafts, sexport_ui::catalog::PORTS.len());
    let out = press(&mut ui, &mut s, "Graft");
    assert!(matches!(out.as_slice(), [Do::Graft { id, repo, .. }] if id == "zelda64recomp" && repo == "Zelda64Recomp/Zelda64Recomp"));
    // Selecting a game in the list on the left opens its page and asks for its backups.
    let side = s.side;
    ui.select_row(side, Some(1));
    let out = feed(&mut ui, &mut s, vec![Response::Selected(side)]);
    assert_eq!(out, vec![]);
    assert_eq!(s.page, Page::Game("velvet".into()));
    ui.paint(&mut vec![0u32; 1280 * 2400]);
}

#[test]
fn a_graft_runs_from_release_to_library() {
    let (mut ui, mut s) = window();
    let mut d = MemDisk::new();
    disk::mkdirs(&mut d, library::DOWNLOADS).unwrap();
    // A zip release with one program in a wrapping folder.
    let mut b = sex_archive::ArchiveBuilder::new(sex_archive::OutputFormat::Zip);
    b.add_file("Zelda64Recompiled/Zelda64Recompiled", 8, 0, &b"\x7fELF0123"[..]).unwrap();
    let mut zip = Vec::new();
    b.write(&mut zip, &mut sex_archive::no_progress).unwrap();
    let hash = sexport_ui::verify::hex(&sexport_ui::verify::sha256(&zip));
    let json = format!(r#"{{"tag_name":"v1.2.1","assets":[{{"name":"Zelda64Recompiled-Linux-X64.zip","size":{},"browser_download_url":"https://github.com/Zelda64Recomp/Zelda64Recomp/releases/download/v1.2.1/Zelda64Recompiled-Linux-X64.zip","digest":"sha256:{hash}"}}]}}"#, zip.len());
    let mut j = Job::new("zelda64recomp", "Zelda 64: Recompiled", "Zelda64Recomp/Zelda64Recomp", 0);
    j.fetched(200, json.as_bytes());
    s.queue.add(j);
    s.jobs_changed(&mut ui, true);
    assert!(s.status_text(&ui).starts_with("Downloading Zelda 64"));
    // The program's side: download into the part file while the job hashes.
    let part = disk::join(library::DOWNLOADS, "zelda64recomp.part");
    d.create(&part).unwrap();
    let j = &mut s.queue.jobs[0];
    assert!(matches!(j.want(), Want::Download { .. }));
    assert!(j.head(200, Some(zip.len() as u64)));
    for chunk in zip.chunks(7) { let at = j.got; d.write_at(&part, at, chunk).unwrap(); j.bytes(chunk); }
    j.downloaded();
    assert_eq!((j.step.clone(), j.checked), (Step::Unpack, Checked::GitHub));
    let u = unpack::unpack(&mut d, &part, j.asset_name(), "/data/sexport/games/zelda64recomp", &mut |_, _| true).unwrap();
    assert_eq!(u.program.as_deref(), Some("Zelda64Recompiled"));
    j.unpacked(Ok(()));
    s.library.put(Game { id: "zelda64recomp".into(), title: "Zelda 64: Recompiled".into(), repo: "Zelda64Recomp/Zelda64Recomp".into(), system: "Nintendo 64".into(),
        version: "v1.2.1".into(), asset: "Zelda64Recompiled-Linux-X64.zip".into(), runs: Runs::Crossdress, program: u.program.unwrap(), saves: "saves".into(),
        sha256: hash, checked: Checked::GitHub, size: u.bytes, added_ms: 0, played_ms: 0, last_played_ms: 0, favourite: false, prefs: Default::default() });
    s.jobs_changed(&mut ui, true);
    assert_eq!(s.games_in_side().len(), 3);
    // Its page says it waits for Crossdress, and Play explains instead of starting.
    s.open(&mut ui, Page::Game("zelda64recomp".into()));
    assert!(press(&mut ui, &mut s, "Needs Crossdress").is_empty());
    // It explains in a dialog; Escape closes it.
    let rs = ui.handle(Event::Key(Key::new(weft::input::code::ESCAPE)));
    assert!(rs.iter().any(|r| matches!(r, Response::Dialog(..))));
    // Check for Update and Prune ask the program; Prune asks the person first.
    assert_eq!(press(&mut ui, &mut s, "Check for Update"), vec![Do::Update("zelda64recomp".into())]);
    assert!(press(&mut ui, &mut s, "Prune…").is_empty());
    let d = s.asking().unwrap();
    ui.close_dialog(d);
    assert_eq!(s.on(&mut ui, &Response::Dialog(d, DialogValue::Button(1))), vec![]);
    assert!(press(&mut ui, &mut s, "Prune…").is_empty());
    let d = s.asking().unwrap();
    assert_eq!(s.on(&mut ui, &Response::Dialog(d, DialogValue::Button(0))), vec![Do::Prune("zelda64recomp".into())]);
}

#[test]
fn saves_show_on_the_page_and_restore_asks_first() {
    let (mut ui, mut s) = window();
    let mut d = MemDisk::new();
    let mut g = s.library.get("velvet").unwrap().clone();
    g.id = "starship".into(); g.title = "Starship".into(); g.repo = "HarbourMasters/Starship".into(); g.checked = Checked::GitHub; g.version = "v1".into();
    s.library.put(g.clone());
    disk::mkdirs(&mut d, &g.saves_folder()).unwrap();
    disk::write_all(&mut d, &disk::join(&g.saves_folder(), "slot1"), b"save").unwrap();
    let zip = disk::join(&g.backups_folder(), &saves::name_for("starship", 1_764_844_903_000));
    assert_eq!(saves::backup(&mut d, &g.saves_folder(), &zip, 0).unwrap(), 1);
    assert_eq!(s.open(&mut ui, Page::Game("starship".into())), vec![Do::Opened("starship".into())]);
    let list = saves::list(&mut d, &g.backups_folder());
    s.set_backups(&mut ui, list);
    assert_eq!(press(&mut ui, &mut s, "Back Up Now"), vec![Do::Backup("starship".into())]);
    assert!(press(&mut ui, &mut s, "Restore…").is_empty());
    let q = s.asking().unwrap();
    ui.close_dialog(q);
    let out = s.on(&mut ui, &Response::Dialog(q, DialogValue::Button(0)));
    assert!(matches!(out.as_slice(), [Do::Restore { id, backup }] if id == "starship" && backup.starts_with("starship-2025-12-04")));
    assert!(matches!(press(&mut ui, &mut s, "Export…").as_slice(), [Do::Export { id, .. }] if id == "starship"));
    assert_eq!(press(&mut ui, &mut s, "Import…"), vec![Do::Import("starship".into())]);
    // A game that came with SexOS keeps its saves itself: no backup buttons.
    s.open(&mut ui, Page::Game("velvet".into()));
    assert!(!s.buttons(&ui).iter().any(|(_, l)| l == "Back Up Now"));
}

#[test]
fn favourites_search_and_adding_a_repository() {
    let (mut ui, mut s) = window();
    s.open(&mut ui, Page::Game("velvet".into()));
    let out = feed(&mut ui, &mut s, vec![Response::Command("sexport.favourite".into())]);
    assert_eq!(out, vec![Do::SaveLibrary]);
    assert!(s.library.get("velvet").unwrap().favourite);
    assert_eq!(s.games_in_side()[0], "velvet");
    // Searching from a game page goes back to the library, filtered.
    ui.focus(Some(s.search));
    let mut rs = Vec::new();
    for c in "drift".chars() { rs.extend(ui.handle(Event::Key(Key::typed(c)))); }
    feed(&mut ui, &mut s, rs);
    assert_eq!(s.page, Page::Library);
    assert_eq!(s.buttons(&ui).iter().filter(|(_, l)| l == "Play").count(), 1);
    // Add a game from GitHub: a catalog repo grafts that port; another gets an id of its own.
    assert!(feed(&mut ui, &mut s, vec![Response::Command("sexport.add".into())]).is_empty());
    let q = s.asking().unwrap();
    let out = s.on(&mut ui, &Response::Dialog(q, DialogValue::Text("hedge-dev/UnleashedRecomp".into())));
    assert!(matches!(out.as_slice(), [Do::Graft { id, .. }] if id == "unleashedrecomp"));
    feed(&mut ui, &mut s, vec![Response::Command("sexport.add".into())]);
    let q = s.asking().unwrap();
    let out = s.on(&mut ui, &Response::Dialog(q, DialogValue::Text("https://github.com/someone/CoolGameRecomp".into())));
    assert!(matches!(out.as_slice(), [Do::Graft { id, repo, .. }] if id == "coolgamerecomp" && repo == "someone/CoolGameRecomp"));
    assert_eq!(sexport_ui::app::id_for_repo("a/Velvet", |c| c == "velvet"), "velvet2");
}

#[test]
fn keyboard_shortcuts_parse() {
    for k in ["Ctrl+N", "Ctrl+Q", "Ctrl+1", "Ctrl+2", "Ctrl+3", "Ctrl+F", "Ctrl+Enter", "F5", "Ctrl+B", "Ctrl+D", "Delete"] {
        assert!(Shortcut::parse(k).is_some(), "{k}");
    }
    let (mut ui, mut s) = window();
    let rs = ui.handle(Event::Key(Key::ctrl(Shortcut::parse("Ctrl+2").unwrap().code)));
    feed(&mut ui, &mut s, rs);
    assert_eq!(s.page, Page::Catalog);
}


#[test]
fn collections_shelves_and_game_settings() {
    let mut ui = Ui::new(1280, 2400, Theme::dark(), Strings::new("en"));
    let mut s = Sexport::build(&mut ui, sexport_ui::with_system_games(sexport_ui::library::Library::default()));
    let mut z = Game::system(sexport_ui::catalog::find("driftspark").unwrap());
    z.id = "zelda64recomp".into(); z.title = "Zelda 64: Recompiled".into(); z.repo = "Zelda64Recomp/Zelda64Recomp".into(); z.checked = Checked::GitHub;
    s.library.put(z);
    s.refresh(&mut ui);
    let click = |s: &mut Sexport, ui: &mut Ui, label: &str| -> Vec<Do> {
        let b = s.buttons(ui).into_iter().find(|(_, l)| l == label).unwrap_or_else(|| panic!("no {label} button")).0;
        s.on(ui, &weft::Response::Clicked(b))
    };
    // The game's settings: launch options and collections through prompts.
    s.open(&mut ui, Page::Game("zelda64recomp".into()));
    let labels: Vec<String> = s.buttons(&ui).into_iter().map(|(_, l)| l).collect();
    assert!(labels.iter().any(|l| l == "Verify Files"), "{labels:?}");
    assert_eq!(click(&mut s, &mut ui, "Verify Files"), vec![Do::Verify("zelda64recomp".into())]);
    let change: Vec<_> = s.buttons(&ui).into_iter().filter(|(_, l)| l == "Change…").map(|(b, _)| b).collect();
    assert_eq!(change.len(), 2);
    s.on(&mut ui, &weft::Response::Clicked(change[1]));
    let d = s.asking().expect("asks for collections");
    let out = s.on(&mut ui, &weft::Response::Dialog(d, weft::DialogValue::Text("N64, Favourite Zeldas, N64, ".into())));
    assert_eq!(out, vec![Do::SaveLibrary]);
    assert_eq!(s.library.get("zelda64recomp").unwrap().prefs.collections, ["N64", "Favourite Zeldas"]);
    let change: Vec<_> = s.buttons(&ui).into_iter().filter(|(_, l)| l == "Change…").map(|(b, _)| b).collect();
    s.on(&mut ui, &weft::Response::Clicked(change[0]));
    let d = s.asking().expect("asks for launch options");
    s.on(&mut ui, &weft::Response::Dialog(d, weft::DialogValue::Text("  --no-intro\n".into())));
    assert_eq!(s.library.get("zelda64recomp").unwrap().prefs.args, "--no-intro");
    // The library's shelves: the collection shows only its games.
    s.open(&mut ui, Page::Library);
    click(&mut s, &mut ui, "N64");
    let labels: Vec<String> = s.buttons(&ui).into_iter().map(|(_, l)| l).collect();
    assert!(labels.iter().any(|l| l.starts_with("Zelda")), "{labels:?}");
    assert!(!labels.iter().any(|l| l.starts_with("Driftspark")), "{labels:?}");
    assert_eq!(click(&mut s, &mut ui, "Check All for Updates"), vec![Do::UpdateAll]);
    assert_eq!(click(&mut s, &mut ui, "Storage"), vec![Do::Storage]);
    assert_eq!(s.page, Page::Storage);
    // Cloud saves: set up from the Storage page; a plain-http address is refused.
    click(&mut s, &mut ui, "Set Up…");
    let d = s.asking().expect("asks where");
    assert_eq!(s.on(&mut ui, &weft::Response::Dialog(d, weft::DialogValue::Text("http://nas/dav".into()))), vec![]);
    click(&mut s, &mut ui, "Set Up…");
    let d = s.asking().expect("asks where");
    let out = s.on(&mut ui, &weft::Response::Dialog(d, weft::DialogValue::Text("github:me/saves".into())));
    let store = sexport_ui::cloud::Store::from_text("github:me/saves").unwrap();
    assert_eq!(out, vec![Do::CloudSetup(Some(store.clone()))]);
    s.cloud.store = Some(store);
    s.set_cloud(&mut ui, Some(vec![sexport_ui::cloud::Entry { game: "zelda64recomp".into(), name: "zelda64recomp-2026-12-04_10-41-07.zip".into(), size: 900, sha256: "a".repeat(64), blob: "b".repeat(40) }]), "1 saves in the cloud");
    assert!(s.buttons(&ui).iter().any(|(_, l)| l == "Change…"));
    s.open(&mut ui, Page::Game("zelda64recomp".into()));
    assert_eq!(click(&mut s, &mut ui, "Download"), vec![Do::CloudDownload { id: "zelda64recomp".into(), name: "zelda64recomp-2026-12-04_10-41-07.zip".into() }]);
    assert_eq!(click(&mut s, &mut ui, "Check Cloud"), vec![Do::CloudRefresh]);
    // Steam & Epic: connect asks for the account; a bad one is refused.
    s.open(&mut ui, Page::Library);
    click(&mut s, &mut ui, "Steam & Epic");
    assert_eq!(s.page, Page::Owned);
    click(&mut s, &mut ui, "Connect Steam…");
    let d = s.asking().expect("asks for the account");
    assert_eq!(s.on(&mut ui, &weft::Response::Dialog(d, weft::DialogValue::Text("https://steamcommunity.com/profiles/76561197960287930".into()))), vec![Do::SteamConnect(sexport_ui::stores::SteamAccount::Id(76561197960287930))]);
    assert_eq!(click(&mut s, &mut ui, "Import Epic Library…"), vec![Do::EpicImport]);
}
