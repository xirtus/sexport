// SPDX-License-Identifier: GPL-3.0-only
//! Sexport, the game launcher: a Steam-like library on Weft for native PC ports of
//! console games (static recompilations and decompilation ports) and the games that
//! come with the system. The core ([`sexport_core`]) does the work; this crate is the
//! window. Everything but the files and the network lives here, so the host tests
//! drive the real UI.
#![cfg_attr(not(test), no_std)]
extern crate alloc;

pub use sexport_core::{catalog, cloud, disk, files, job, json, library, mods, net, release, saves, stores, sync, unpack, verify, with_system_games};

pub mod app;
pub mod cover;
pub mod driver;

pub use app::{Do, Page, Sexport};
