//! The Keepers desktop app: starts the host in `keepers_app`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    keepers_app::run();
}
