# Sexport

Sexport is a game launcher in the style of Steam's library, made first for
[SexOS](https://github.com/Xaebia/sexos) and meant to replace other launchers
on every platform. It grafts native PC ports of console games (static
recompilations and decompilation ports) straight from their developers' GitHub
releases, checks every download's SHA-256, unpacks it safely, starts it, and
keeps each game's saves backed up.

## Layout

- `core/` (`sexport-core`): the portable part. Game catalog, library file,
  GitHub releases, download jobs with SHA-256 checks, zip/tar/7z unpacking,
  save backups, mods. `no_std` + `alloc`; the platform supplies files
  (`disk::Disk`) and carries out the network requests a job asks for.
- `ui/` (`sexport-ui`): the window, built on Weft (the SexOS toolkit), and the
  driver. Library grid, game pages, catalog, downloads, saves, mods. The driver
  does everything between the window and the system the same way on every
  platform; a platform implements its small `Platform` trait (files, network,
  starting a game, the system's Open and Save boxes). Host tests drive the real
  UI and the driver with no window system.

## Mods

Each game has a Mods page. Mods come from Thunderstore (the game's community,
with dependencies grafted first), from any GitHub project's newest release, or
from any https address. Sexport records every file a mod puts down, so it can
switch a mod off (its files get `.off`), back on, update it or prune it without
touching anything else, and two mods can never own the same file. GameBanana
and Nexus Mods (with your key in Leeloo Multipass) come next.

Each platform adds a small program around these two crates. The SexOS program
lives in the SexOS tree (`apps/sexport`), which pins this repository by commit
and builds it against its own Weft. Desktop programs (Linux, macOS, Windows)
come with Weft's desktop back end.

## Building

    cargo test --workspace

The shared SexOS crates (Weft, sex-archive, sex-fetch) come from the SexOS
repository, pinned by commit in `Cargo.toml`.

## License

GPL-3.0-only. See `LICENSE`.
