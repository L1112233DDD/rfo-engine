#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod cover;
mod game;
mod hosting;
mod join;
mod links;
mod manifest;
mod servers;
mod update;
mod window;

use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Threading::CreateMutexW;

/// True for the first launcher. The mutex lives as long as the process.
fn first_instance() -> bool {
    unsafe {
        match CreateMutexW(None, false, w!("Local\\RfoLauncher")) {
            Ok(handle) => {
                let first = GetLastError() != ERROR_ALREADY_EXISTS;
                if !first {
                    let _ = windows::Win32::Foundation::CloseHandle(handle);
                }
                first
            }
            Err(_) => true,
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let link = args.iter().find_map(|a| servers::parse_target(a).filter(|_| a.contains("://")));
    // After an update the old launcher needs a moment to close.
    let restarted = args.iter().any(|a| a == "--restarted");
    let deadline = Instant::now() + Duration::from_secs(if restarted { 12 } else { 0 });
    while !first_instance() {
        if Instant::now() >= deadline {
            let given = link.as_deref().map(servers::invite_link);
            if !links::hand_over(window::CLASS, given.as_deref()) {
                window::fatal("The launcher is already running.");
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    let app = app::App::new(link, Box::new(window::wake));
    app.apply_link_setting();
    if let Err(e) = window::run(app) {
        window::fatal(&format!(
            "The launcher needs the Microsoft Edge WebView2 Runtime (Evergreen). Install or repair it, then start the launcher again.\n\n{e}"
        ));
    }
}
