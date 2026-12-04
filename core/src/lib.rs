// SPDX-License-Identifier: GPL-3.0-only
//! Sexport's portable core. It finds each port's newest GitHub release, picks the
//! build for this machine, downloads it while hashing, refuses it unless its SHA-256
//! matches what GitHub or the developer published (or says plainly that the release
//! offers none), unpacks it safely and keeps every game's saves backed up.
//!
//! Nothing here touches files or the network directly: the platform implements
//! [`disk::Disk`] and carries out the requests a [`job::Job`] asks for, so the same
//! core runs on SexOS and, later, on other systems.
#![cfg_attr(not(test), no_std)]
extern crate alloc;

pub mod catalog;
pub mod cloud;
pub mod disk;
pub mod files;
pub mod job;
pub mod json;
pub mod library;
pub mod mods;
pub mod net;
pub mod release;
pub mod saves;
pub mod stores;
pub mod sync;
pub mod unpack;
pub mod verify;

/// The library with every game that comes with SexOS in it.
pub fn with_system_games(mut lib: library::Library) -> library::Library {
    for p in catalog::NATIVE { if lib.get(p.id).is_none() { lib.games.push(library::Game::system(p)); } }
    lib
}
