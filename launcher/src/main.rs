mod manifest;
mod theme;
mod update;

use anyhow::{Context, Result};
use eframe::egui;
use rfo_shared::{extracted, Catalog, RfoConfig, ServerInfo, DEFAULT_SERVER_PORT, LOCAL_IPC_PORT};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Servers,
    Armory,
    Settings,
    Console,
}

enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available(manifest::Manifest),
    Installing,
    Installed(String),
    Failed(String),
}

#[derive(Default)]
struct LaunchState {
    game_child: Option<Child>,
    server_child: Option<Child>,
    last_status: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct UiState {
    config: RfoConfig,
    servers: Vec<ServerInfo>,
    selected_server: Option<usize>,
}

impl Default for UiState {
    fn default() -> Self {
        let servers = vec![
            ServerInfo {
                name: "RFO EU Official (Milan)".into(),
                // Replaced in `RfoApp::new` by `server_addr` from rfo.toml.
                addr: format!("127.0.0.1:{DEFAULT_SERVER_PORT}"),
                players: 0,
                max_players: rfo_shared::MAX_PLAYERS,
                ping_ms: 0,
                online: false,
            },
            ServerInfo {
                name: "Local RFO Server".into(),
                addr: format!("127.0.0.1:{DEFAULT_SERVER_PORT}"),
                players: 0,
                max_players: rfo_shared::MAX_PLAYERS,
                ping_ms: 0,
                online: false,
            },
        ];
        Self {
            config: RfoConfig::default(),
            servers,
            selected_server: Some(0),
        }
    }
}

struct RfoApp {
    page: Page,
    ui: UiState,
    launch: LaunchState,
    logs: Arc<Mutex<Vec<String>>>,
    config_path: PathBuf,
    last_ping: Instant,
    base_folder_input: String,
    catalog: Catalog,
    weapon_search: String,
    vehicle_search: String,
    bridge_role: String,
    bridge_connected: bool,
    last_ipc_poll: Instant,
    update: Arc<Mutex<UpdateState>>,
    /// Captured at startup: self-update renames the running image.
    self_exe: PathBuf,
}

const fn local_ipc_addr() -> std::net::SocketAddr {
    std::net::SocketAddr::V4(std::net::SocketAddrV4::new(
        std::net::Ipv4Addr::LOCALHOST,
        LOCAL_IPC_PORT,
    ))
}

impl RfoApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let config_path = default_config_path();
        let mut ui = UiState::default();
        // A launcher unpacked into a fresh folder has no rfo.toml of its own: adopt the
        // installed VODKA one so its name, token and server address are not overwritten.
        let installed = find_vodka_mods_dir().map(|mods| mods.join("rfo.toml"));
        if let Ok(cfg) = load_config(&config_path) {
            ui.config = cfg;
        } else if let Some(cfg) = installed.as_deref().and_then(|p| load_config(p).ok()) {
            ui.config = cfg;
            let _ = save_config(&config_path, &ui.config);
        }
        if let Some(official) = ui.servers.first_mut() {
            official.addr = ui.config.server_addr.clone();
        }
        if ui.config.player_token.trim().is_empty() {
            ui.config.player_token = Uuid::new_v4().to_string();
            let _ = save_config(&config_path, &ui.config);
            if let Some(vodka_mods) = find_vodka_mods_dir() {
                if vodka_mods.join("rfo_bridge.asi").exists() {
                    let _ = save_config(&vodka_mods.join("rfo.toml"), &ui.config);
                }
            }
        }
        // Auto-detect game folder on friends' PCs if configured exe paths are missing.
        if !Path::new(&ui.config.engine_exe).exists() && !Path::new(&ui.config.game_exe).exists() {
            if let Some(found) = auto_detect_base_folder() {
                apply_base_folder(&mut ui.config, &found);
            }
        }
        let base_folder_input = Path::new(&ui.config.game_root)
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| ui.config.game_root.clone());
        let logs = Arc::new(Mutex::new(vec![
            "[rfo] launcher booted".into(),
            format!("[rfo] config: {}", config_path.display()),
        ]));
        let app = Self {
            page: Page::Home,
            ui,
            launch: LaunchState::default(),
            logs,
            config_path,
            last_ping: Instant::now() - Duration::from_secs(10),
            base_folder_input,
            catalog: Catalog::load(),
            weapon_search: String::new(),
            vehicle_search: String::new(),
            bridge_role: "unknown".into(),
            bridge_connected: false,
            last_ipc_poll: Instant::now() - Duration::from_secs(10),
            update: Arc::new(Mutex::new(UpdateState::Idle)),
            self_exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rfo-launcher.exe")),
        };
        app.check_for_updates(&cc.egui_ctx);
        app
    }

    fn check_for_updates(&self, ctx: &egui::Context) {
        {
            let mut state = self.update.lock().unwrap();
            if matches!(*state, UpdateState::Checking | UpdateState::Installing | UpdateState::Installed(_)) {
                return;
            }
            *state = UpdateState::Checking;
        }
        let (state, logs, ctx) = (self.update.clone(), self.logs.clone(), ctx.clone());
        std::thread::spawn(move || {
            let next = match update::check() {
                Ok(Some(release)) => {
                    push_log(&logs, format!("[rfo] update available: {}", release.version));
                    UpdateState::Available(release)
                }
                Ok(None) => UpdateState::UpToDate,
                Err(e) => {
                    push_log(&logs, format!("[rfo] update check failed: {e:#}"));
                    UpdateState::Failed(format!("Update check failed: {e:#}"))
                }
            };
            *state.lock().unwrap() = next;
            ctx.request_repaint();
        });
    }

    fn install_update(&self, release: manifest::Manifest, ctx: &egui::Context) {
        *self.update.lock().unwrap() = UpdateState::Installing;
        let (state, logs, ctx) = (self.update.clone(), self.logs.clone(), ctx.clone());
        let self_exe = self.self_exe.clone();
        std::thread::spawn(move || {
            let mods = std::env::var_os("LOCALAPPDATA")
                .map(|local| PathBuf::from(local).join("VODKA").join("mods"));
            let next = match update::download_and_install(&release, &self_exe, mods.as_deref()) {
                Ok(lines) => {
                    let mut summary = format!("Updated to {}.", release.version);
                    for line in lines {
                        if line.contains("skipped") {
                            summary = format!("{summary} {}", line.trim_start_matches("[rfo] "));
                        }
                        push_log(&logs, line);
                    }
                    UpdateState::Installed(summary)
                }
                Err(e) => {
                    push_log(&logs, format!("[rfo] update failed: {e:#}"));
                    UpdateState::Failed(format!("Update failed: {e:#}"))
                }
            };
            *state.lock().unwrap() = next;
            ctx.request_repaint();
        });
    }

    fn restart(&mut self, ctx: &egui::Context) {
        match Command::new(&self.self_exe).spawn() {
            Ok(_) => {
                self.stop_server();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.log(format!("[rfo] restart failed, start the launcher manually: {e}")),
        }
    }

    fn update_bar(&mut self, ui: &mut egui::Ui) {
        let mut check = false;
        let mut install = None;
        let mut restart = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(format!("v{}", update::CURRENT_VERSION)).color(egui::Color32::GRAY));
            match &*self.update.lock().unwrap() {
                UpdateState::Idle => check = ui.button("Check for updates").clicked(),
                UpdateState::Checking => {
                    ui.spinner();
                    ui.label("Checking for updates...");
                }
                UpdateState::UpToDate => {
                    ui.label("Up to date");
                    check = ui.button("Check for updates").clicked();
                }
                UpdateState::Available(release) => {
                    ui.colored_label(theme::ACCENT, format!("Version {} is available", release.version));
                    if ui.button("Update now").clicked() {
                        install = Some(release.clone());
                    }
                }
                UpdateState::Installing => {
                    ui.spinner();
                    ui.label("Downloading and verifying update...");
                }
                UpdateState::Installed(summary) => {
                    restart = ui.button("Restart now").clicked();
                    ui.colored_label(egui::Color32::from_rgb(120, 220, 120), summary);
                }
                UpdateState::Failed(message) => {
                    check = ui.button("Check for updates").clicked();
                    ui.colored_label(egui::Color32::from_rgb(220, 90, 90), message);
                }
            }
        });
        if check {
            self.check_for_updates(ui.ctx());
        }
        if let Some(release) = install {
            self.install_update(release, ui.ctx());
        }
        if restart {
            self.restart(ui.ctx());
        }
    }

    fn log(&self, msg: impl Into<String>) {
        push_log(&self.logs, msg.into());
    }

    fn save_cfg(&self) {
        match save_config(&self.config_path, &self.ui.config) {
            Ok(_) => {
                self.log(format!("[rfo] config saved -> {}", self.config_path.display()));
                if let Some(vodka_mods) = find_vodka_mods_dir() {
                    if vodka_mods.join("rfo_bridge.asi").exists() {
                        let _ = save_config(&vodka_mods.join("rfo.toml"), &self.ui.config);
                    }
                }
            }
            Err(e) => self.log(format!("[rfo] config save failed: {e:#}")),
        }
    }

    fn selected_addr(&self) -> String {
        self.ui
            .selected_server
            .and_then(|i| self.ui.servers.get(i))
            .map(|s| s.addr.clone())
            .unwrap_or_else(|| self.ui.config.server_addr.clone())
    }

    fn start_server(&mut self) {
        if self.launch.server_child.is_some() {
            self.log("[rfo] server already running");
            return;
        }
        let server_bin = find_sibling_bin("rfo-server");
        // The selected entry is what clients dial (often a public IP); a local server binds all interfaces.
        let selected = self.selected_addr();
        let port = selected
            .rsplit_once(':')
            .and_then(|(_, p)| p.trim().parse::<u16>().ok())
            .unwrap_or(30120);
        let addr = format!("0.0.0.0:{port}");
        let mut cmd = Command::new(&server_bin);
        cmd.arg(&addr);
        match cmd.spawn() {
            Ok(child) => {
                self.log(format!("[rfo] server started: {} {}", server_bin.display(), addr));
                self.launch.server_child = Some(child);
            }
            Err(e) => {
                self.log(format!("[rfo] failed to start server {}: {e}", server_bin.display()));
                self.log("[rfo] tip: run `cargo run -p rfo-server -- 0.0.0.0:30120` in the rfo-engine folder");
            }
        }
    }

    fn stop_server(&mut self) {
        if let Some(mut c) = self.launch.server_child.take() {
            let _ = c.kill();
            let _ = c.wait();
            self.log("[rfo] server stopped");
        }
    }

    fn launch_game(&mut self) {
        let selected = self.selected_addr();
        if self.ui.config.server_addr != selected {
            self.ui.config.server_addr = selected;
        }
        self.save_cfg();

        // Always prefer VODKA if installed so ViceHook.dll + rfo_bridge.asi load with full native coordinates & Lua VM!
        if find_vodka_mods_dir().is_some() {
            self.install_to_vodka();
            if let Some(vodka_exe) = find_vodka_launcher_exe() {
                match Command::new(&vodka_exe)
                    .current_dir(vodka_exe.parent().unwrap_or_else(|| Path::new(".")))
                    .spawn()
                {
                    Ok(child) => {
                        let pid = child.id();
                        self.log(format!(
                            "[rfo] installed rfo_bridge.asi & launched VODKA ({}) -> click Play in VODKA!",
                            vodka_exe.display()
                        ));
                        self.launch.game_child = Some(child);
                        self.launch.last_status = format!("VODKA Ready (pid {pid})");
                        return;
                    }
                    Err(e) => {
                        self.log(format!("[rfo] failed launching VODKA {}: {e}", vodka_exe.display()));
                    }
                }
            }
        }

        let game_exe = PathBuf::from(&self.ui.config.game_exe);
        let engine_exe = PathBuf::from(&self.ui.config.engine_exe);
        let launch_target = if engine_exe.exists() { engine_exe.clone() } else { game_exe.clone() };

        if !launch_target.exists() {
            self.log(format!("[rfo] launch target not found: {}", launch_target.display()));
            return;
        }

        let engine_root = PathBuf::from(&self.ui.config.engine_root);
        let cache_dir = engine_root.join("cache");
        let data_dir = engine_root.join("data");
        let logs_dir = engine_root.join("logs");
        let bin_dir = engine_root.join("bin");
        let _ = fs::create_dir_all(&cache_dir);
        let _ = fs::create_dir_all(&data_dir);
        let _ = fs::create_dir_all(&logs_dir);

        let mut cmd = Command::new(&launch_target);
        if engine_exe.exists() {
            cmd.current_dir(&engine_root);
            cmd.args([
                "run",
                &self.ui.config.game_exe,
                "--execute",
                "--console",
                "series-s",
                "--",
                "-skipToIIS",
            ]);
            cmd.env("LARP_CACHE_DIR", &cache_dir)
                .env("LARP_DATA_DIR", &data_dir)
                .env("LARP_DLSS_PATH", bin_dir.join("dlss"))
                .env("LARP_FSR_PATH", bin_dir.join("fsr"))
                .env("LARP_DS_TRIGGERS", "1")
                .env("LARP_PROMPTS", "auto")
                .env("LARP_TRAINER", "1")
                .env("LARP_CORES", "free")
                .env("LARP_FRAME_RATE", "60");
        } else {
            cmd.current_dir(launch_target.parent().unwrap_or_else(|| Path::new(".")));
        }
        cmd.env("RFO_CONFIG_PATH", &self.config_path);

        match cmd.spawn() {
            Ok(child) => {
                self.log(format!("[rfo] launched: {}", launch_target.display()));
                let pid = child.id();
                self.launch.game_child = Some(child);
                self.launch.last_status = format!("Running (pid {pid})");

                let auto_bridge = self.ui.config.auto_inject_bridge;
                let extra_dlls = self.ui.config.extra_dlls.clone();
                let logs = self.logs.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(2500));
                    if auto_bridge {
                        let bridge = find_sibling_bin("rfo_bridge.dll");
                        if !bridge.exists() {
                            push_log(&logs, format!("[rfo] bridge dll not found: {}", bridge.display()));
                        } else {
                            match inject_dll(pid, &bridge) {
                                Ok(_) => push_log(&logs, format!("[rfo] injected bridge into pid {pid}: {}", bridge.display())),
                                Err(e) => push_log(&logs, format!("[rfo] bridge injection failed: {e:#}")),
                            }
                        }
                    }
                    for dll in extra_dlls {
                        let p = PathBuf::from(&dll);
                        if !p.exists() {
                            push_log(&logs, format!("[rfo] extra dll missing, skipping: {}", p.display()));
                            continue;
                        }
                        match inject_dll(pid, &p) {
                            Ok(_) => push_log(&logs, format!("[rfo] injected: {}", p.display())),
                            Err(e) => push_log(&logs, format!("[rfo] inject failed {}: {e:#}", p.display())),
                        }
                    }
                });
            }
            Err(e) => {
                self.log(format!("[rfo] failed to launch {}: {e}", launch_target.display()));
            }
        }
    }

    fn attach_to_running_game(&mut self) {
        let selected = self.selected_addr();
        if self.ui.config.server_addr != selected {
            self.ui.config.server_addr = selected;
        }
        self.save_cfg();

        let bridge = find_sibling_bin("rfo_bridge.dll");
        if !bridge.exists() {
            self.log(format!("[rfo] bridge dll not found: {}", bridge.display()));
            return;
        }
        let pids = find_running_game_pids();
        if pids.is_empty() {
            self.log("[rfo] no running GTA VI.exe / game_scarlett_master.exe found. Start the game first!");
            self.launch.last_status = "No running game found".into();
            return;
        }
        for (pid, name) in pids {
            match inject_dll(pid, &bridge) {
                Ok(_) => {
                    self.log(format!("[rfo] attached bridge to {name} (pid {pid})"));
                    self.launch.last_status = format!("Attached to {name} (pid {pid})");
                }
                Err(e) => {
                    self.log(format!("[rfo] attach to {name} (pid {pid}) failed: {e:#}"));
                }
            }
        }
    }

    fn install_to_vodka(&mut self) {
        let selected = self.selected_addr();
        if self.ui.config.server_addr != selected {
            self.ui.config.server_addr = selected;
        }
        self.save_cfg();

        let bridge = find_sibling_bin("rfo_bridge.dll");
        let vicehook = find_sibling_bin("ViceHook.dll");
        let hid_loader = find_sibling_bin("hid.dll");
        if !bridge.exists() {
            self.log(format!("[rfo] bridge dll not found: {}", bridge.display()));
            return;
        }

        // 1. Install into %LOCALAPPDATA%\VODKA\mods (if VODKA is installed)
        if let Some(mods_dir) = find_vodka_mods_dir() {
            if let Some(vodka_root) = mods_dir.parent() {
                let dest_hid = vodka_root.join("hid.dll");
                if hid_loader.exists() && !dest_hid.exists() {
                    let _ = fs::copy(&hid_loader, &dest_hid);
                }
            }
            let dest_vh = mods_dir.join("ViceHook.dll");
            if vicehook.exists() && !dest_vh.exists() {
                let _ = fs::copy(&vicehook, &dest_vh);
            }
            let dest_asi = mods_dir.join("rfo_bridge.asi");
            let dest_cfg = mods_dir.join("rfo.toml");
            match fs::copy(&bridge, &dest_asi) {
                Ok(_) => {
                    if let Err(e) = save_config(&dest_cfg, &self.ui.config) {
                        self.log(format!("[rfo] failed to save VODKA rfo.toml: {e:#}"));
                    } else {
                        self.log(format!("[rfo] installed ViceHook + rfo_bridge.asi into VODKA: {}", dest_asi.display()));
                        self.launch.last_status = "Installed to VODKA/mods".into();
                    }
                }
                Err(e) => {
                    self.log(format!("[rfo] failed to copy to {}: {e}", dest_asi.display()));
                }
            }
        }

        // 2. Also install into <game_root>\mods & <engine_root>\bin for standalone non-VODKA launches
        let game_root = PathBuf::from(&self.ui.config.game_root);
        if game_root.is_dir() {
            let gmods = game_root.join("mods");
            let _ = fs::create_dir_all(&gmods);
            if vicehook.exists() && !gmods.join("ViceHook.dll").exists() {
                let _ = fs::copy(&vicehook, gmods.join("ViceHook.dll"));
            }
            let _ = fs::copy(&bridge, gmods.join("rfo_bridge.asi"));
            let _ = save_config(&gmods.join("rfo.toml"), &self.ui.config);
        }
        let engine_bin = PathBuf::from(&self.ui.config.engine_root).join("bin");
        if engine_bin.is_dir() && hid_loader.exists() && !engine_bin.join("hid.dll").exists() {
            let _ = fs::copy(&hid_loader, engine_bin.join("hid.dll"));
        }
    }

    fn poll_children(&mut self) {
        if let Some(child) = self.launch.game_child.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.log(format!("[rfo] game exited: {status}"));
                    self.launch.game_child = None;
                    self.launch.last_status = "Exited".into();
                }
                Ok(None) => {}
                Err(e) => {
                    self.log(format!("[rfo] game wait error: {e}"));
                    self.launch.game_child = None;
                }
            }
        }
        if let Some(child) = self.launch.server_child.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.log(format!("[rfo] server exited: {status}"));
                    self.launch.server_child = None;
                }
                Ok(None) => {}
                Err(e) => {
                    self.log(format!("[rfo] server wait error: {e}"));
                    self.launch.server_child = None;
                }
            }
        }
    }

    fn ping_servers(&mut self) {
        if self.last_ping.elapsed() < Duration::from_secs(5) {
            return;
        }
        self.last_ping = Instant::now();
        for s in &mut self.ui.servers {
            let addr = s.addr.clone();
            let start = Instant::now();
            let online = std::net::TcpStream::connect_timeout(
                &addr.parse().unwrap_or_else(|_| "127.0.0.1:30120".parse().unwrap()),
                Duration::from_millis(400),
            )
            .is_ok();
            s.online = online;
            s.ping_ms = if online { start.elapsed().as_millis() as u32 } else { 0 };
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(egui::RichText::new("RFO Engine").size(28.0).strong().color(theme::ACCENT));
            ui.label(egui::RichText::new("  FiveM-style launcher for GTA VI (Scarlett)").color(egui::Color32::GRAY));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let status = if self.launch.game_child.is_some() { "GAME RUNNING" } else { "IDLE" };
                let color = if self.launch.game_child.is_some() { egui::Color32::from_rgb(120, 220, 120) } else { egui::Color32::GRAY };
                ui.label(egui::RichText::new(status).color(color).strong());
            });
        });
        ui.add_space(4.0);
        ui.separator();
    }

    fn side_nav(&mut self, ui: &mut egui::Ui) {
        ui.vertical(|ui| {
            ui.set_width(150.0);
            ui.add_space(8.0);
            let btn = |ui: &mut egui::Ui, label: &str, active: bool| {
                let text = egui::RichText::new(label).size(16.0);
                let b = egui::Button::new(text).min_size(egui::vec2(140.0, 34.0));
                let b = if active { b.fill(egui::Color32::from_rgb(60, 45, 40)) } else { b };
                ui.add(b)
            };
            if btn(ui, "Home", self.page == Page::Home).clicked() { self.page = Page::Home; }
            if btn(ui, "Servers", self.page == Page::Servers).clicked() { self.page = Page::Servers; }
            if btn(ui, "Armory & Spawn", self.page == Page::Armory).clicked() { self.page = Page::Armory; }
            if btn(ui, "Settings", self.page == Page::Settings).clicked() { self.page = Page::Settings; }
            if btn(ui, "Console", self.page == Page::Console).clicked() { self.page = Page::Console; }
            ui.add_space(20.0);
            ui.separator();
            ui.add_space(10.0);
            ui.label(egui::RichText::new("Player").color(egui::Color32::GRAY));
            ui.label(egui::RichText::new(&self.ui.config.player_name).strong());
            ui.label(egui::RichText::new(format!("Role: {}", self.bridge_role)).small().color(
                if self.bridge_role == "admin" { egui::Color32::from_rgb(100, 220, 100) } else { egui::Color32::GRAY }
            ));
            ui.add_space(10.0);
            ui.label(egui::RichText::new("Server").color(egui::Color32::GRAY));
            ui.label(egui::RichText::new(self.selected_addr()).small());
        });
    }

    fn page_home(&mut self, ui: &mut egui::Ui) {
        ui.heading("Welcome back");
        ui.add_space(6.0);
        ui.label("RFO Engine wires a FiveM-style flow around your GTA VI Scarlett build: launch, inject, connect, sync.");
        ui.add_space(12.0);

        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Extracted game values").strong());
            ui.monospace(format!("Display name : {}", extracted::DISPLAY_NAME));
            ui.monospace(format!("Identity     : {} v{}", extracted::IDENTITY_NAME, extracted::IDENTITY_VERSION));
            ui.monospace(format!("Title/Store  : {} / {}", extracted::TITLE_ID, extracted::STORE_ID));
            ui.monospace(format!("Game EXE     : {} ({} bytes)", extracted::GAME_EXE, extracted::GAME_EXE_BYTES));
            ui.monospace(format!("Engine EXE   : {} ({} bytes)", extracted::ENGINE_EXE, extracted::ENGINE_EXE_BYTES));
            ui.monospace(format!("Target       : {} / {}", extracted::TARGET_DEVICE_FAMILY, extracted::GAME_EXE_ID));
            ui.monospace(format!("Console/FR   : {} @ {} fps", extracted::DEFAULT_CONSOLE_PROFILE, extracted::DEFAULT_FRAME_RATE));
            ui.monospace(format!("Cache/Data   : {} | {}", extracted::DEFAULT_CACHE_DIR, extracted::DEFAULT_DATA_DIR));
            ui.monospace(format!("RPF archives : {}", extracted::RPF_ARCHIVES.len()));
        });

        ui.add_space(14.0);
        ui.horizontal(|ui| {
            let play = egui::Button::new(egui::RichText::new("▶  PLAY").size(20.0).strong())
                .min_size(egui::vec2(160.0, 44.0))
                .fill(egui::Color32::from_rgb(70, 140, 70));
            if ui.add(play).clicked() {
                self.launch_game();
            }
            if ui.add(egui::Button::new("Attach to Running Game").min_size(egui::vec2(170.0, 44.0))).clicked() {
                self.attach_to_running_game();
            }
            if ui.add(egui::Button::new("Install to VODKA").min_size(egui::vec2(150.0, 44.0))).clicked() {
                self.install_to_vodka();
            }
            if ui.add(egui::Button::new("Start Local Server").min_size(egui::vec2(150.0, 44.0))).clicked() {
                self.start_server();
            }
            if ui.add(egui::Button::new("Stop Server").min_size(egui::vec2(120.0, 44.0))).clicked() {
                self.stop_server();
            }
        });
        ui.add_space(8.0);
        ui.label(egui::RichText::new(&self.launch.last_status).color(egui::Color32::GRAY));
    }

    fn page_servers(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Servers");
            if ui.button("Refresh").clicked() {
                self.last_ping = Instant::now() - Duration::from_secs(10);
            }
            if ui.button("Add server").clicked() {
                self.ui.servers.push(ServerInfo {
                    name: "New Server".into(),
                    addr: format!("127.0.0.1:{DEFAULT_SERVER_PORT}"),
                    players: 0,
                    max_players: 32,
                    ping_ms: 0,
                    online: false,
                });
                self.ui.selected_server = Some(self.ui.servers.len() - 1);
            }
        });
        ui.add_space(8.0);

        let mut remove: Option<usize> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for i in 0..self.ui.servers.len() {
                let selected = self.ui.selected_server == Some(i);
                let s = self.ui.servers[i].clone();
                egui::Frame::group(ui.style()).fill(if selected { egui::Color32::from_rgb(45, 40, 38) } else { egui::Color32::from_rgb(28, 28, 28) }).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let dot = if s.online { egui::Color32::from_rgb(100, 220, 100) } else { egui::Color32::from_rgb(220, 90, 90) };
                        ui.colored_label(dot, "●");
                        ui.label(egui::RichText::new(&s.name).strong().size(16.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Remove").clicked() { remove = Some(i); }
                            if ui.small_button("Select").clicked() { self.ui.selected_server = Some(i); }
                            ui.label(format!("{}ms", s.ping_ms));
                            ui.label(format!("{}/{}", s.players, s.max_players));
                            ui.monospace(&s.addr);
                        });
                    });
                });
                ui.add_space(4.0);
            }
        });

        if let Some(i) = remove {
            if i < self.ui.servers.len() {
                self.ui.servers.remove(i);
                self.ui.selected_server = self.ui.servers.is_empty().then_some(0).or(Some(0));
                if self.ui.servers.is_empty() { self.ui.selected_server = None; }
            }
        }

        ui.add_space(10.0);
        if let Some(i) = self.ui.selected_server {
            if let Some(s) = self.ui.servers.get_mut(i) {
                ui.separator();
                ui.label(egui::RichText::new("Selected server").strong());
                ui.horizontal(|ui| { ui.label("Name"); ui.text_edit_singleline(&mut s.name); });
                ui.horizontal(|ui| { ui.label("Addr"); ui.text_edit_singleline(&mut s.addr); });
            }
        }
    }

    fn page_settings(&mut self, ui: &mut egui::Ui) {
        ui.heading("Settings");
        ui.add_space(8.0);
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Quick Game Folder:");
                ui.text_edit_singleline(&mut self.base_folder_input);
                if ui.button("Apply Folder").clicked() {
                    let base = PathBuf::from(self.base_folder_input.trim());
                    apply_base_folder(&mut self.ui.config, &base);
                    self.save_cfg();
                    self.log(format!("[rfo] applied base folder: {}", base.display()));
                }
            });
            ui.add_space(6.0);
            egui::Grid::new("settings_grid").num_columns(2).spacing([20.0, 8.0]).show(ui, |ui| {
                ui.label("Player name"); ui.text_edit_singleline(&mut self.ui.config.player_name); ui.end_row();
                ui.label("Server address"); ui.text_edit_singleline(&mut self.ui.config.server_addr); ui.end_row();
                ui.label("Game root"); ui.text_edit_singleline(&mut self.ui.config.game_root); ui.end_row();
                ui.label("Engine root"); ui.text_edit_singleline(&mut self.ui.config.engine_root); ui.end_row();
                ui.label("Game EXE"); ui.text_edit_singleline(&mut self.ui.config.game_exe); ui.end_row();
                ui.label("Engine EXE"); ui.text_edit_singleline(&mut self.ui.config.engine_exe); ui.end_row();
                ui.label("SMSM Loader"); ui.text_edit_singleline(&mut self.ui.config.smsm_loader); ui.end_row();
                ui.label("Bindings INI"); ui.text_edit_singleline(&mut self.ui.config.bindings_ini); ui.end_row();
                ui.label("Controls INI"); ui.text_edit_singleline(&mut self.ui.config.controls_ini); ui.end_row();
                ui.label("OptiScaler INI"); ui.text_edit_singleline(&mut self.ui.config.optiscaler_ini); ui.end_row();
            });
            ui.add_space(8.0);
            ui.checkbox(&mut self.ui.config.auto_inject_bridge, "Auto-inject rfo_bridge.dll after launch");
            ui.add_space(8.0);
            ui.label(egui::RichText::new("Extra DLLs to inject (one per line)").strong());
            let mut dlls_text = self.ui.config.extra_dlls.join("\n");
            if ui.add(egui::TextEdit::multiline(&mut dlls_text).desired_rows(4).desired_width(f32::INFINITY)).changed() {
                self.ui.config.extra_dlls = dlls_text.lines().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Save config").clicked() { self.save_cfg(); }
                if ui.button("Reload config").clicked() {
                    match load_config(&self.config_path) {
                        Ok(cfg) => { self.ui.config = cfg; self.log("[rfo] config reloaded"); }
                        Err(e) => self.log(format!("[rfo] reload failed: {e:#}")),
                    }
                }
                if ui.button("Reset to extracted defaults").clicked() {
                    self.ui.config = reset_config(&self.ui.config);
                    self.log("[rfo] paths and options reset to extracted defaults (name, token and server kept)");
                }
            });
        });
    }

    fn poll_bridge_ipc(&mut self) {
        if self.last_ipc_poll.elapsed() < Duration::from_secs(3) {
            return;
        }
        self.last_ipc_poll = Instant::now();
        let addr = local_ipc_addr();
        if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(60)) {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(120)));
            let _ = writeln!(stream, r#"{{"cmd":"status"}}"#);
            let mut line = String::new();
            let mut reader = BufReader::new(&stream);
            if reader.read_line(&mut line).is_ok() {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) {
                    self.bridge_connected = v.get("connected").and_then(|x| x.as_bool()).unwrap_or(false);
                    if let Some(r) = v.get("role").and_then(|x| x.as_str()) {
                        self.bridge_role = r.to_string();
                    }
                }
            }
        } else {
            self.bridge_connected = false;
        }
    }

    fn send_bridge_action(&self, kind: &str, hash: u64, label: &str) {
        let addr = local_ipc_addr();
        match TcpStream::connect_timeout(&addr, Duration::from_millis(150)) {
            Ok(mut stream) => {
                let payload = serde_json::json!({ "kind": kind, "hash": hash, "label": label });
                if writeln!(stream, "{payload}").is_ok() {
                    self.log(format!("[rfo] sent action {kind}: {label}"));
                }
            }
            Err(e) => {
                self.log(format!("[rfo] bridge IPC offline (start game first): {e}"));
            }
        }
    }

    fn page_armory(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Armory & Vehicle Spawner");
            ui.add_space(12.0);
            let status_txt = if self.bridge_connected {
                format!("BRIDGE ONLINE • Role: {}", self.bridge_role)
            } else {
                "BRIDGE OFFLINE (launch game first)".into()
            };
            let color = if self.bridge_connected && self.bridge_role == "admin" {
                egui::Color32::from_rgb(100, 220, 100)
            } else {
                egui::Color32::from_rgb(245, 160, 60)
            };
            ui.label(egui::RichText::new(status_txt).color(color).strong());
        });
        ui.label(egui::RichText::new("Requires 'admin' role (or 'moderator'/'vip') assigned from txAdmin.").color(egui::Color32::GRAY));
        ui.add_space(8.0);

        ui.horizontal(|ui| {
            if ui.button("Tactical Safe Loadout (4 Weapons)").clicked() {
                self.send_bridge_action("give_safe_loadout", 0, "Tactical Safe Loadout");
            }
            if ui.button("Heal & Fix Character").clicked() {
                self.send_bridge_action("heal_fix", 0, "Fix & Heal");
            }
            if ui.button("Safe Respawn").clicked() {
                self.send_bridge_action("safe_respawn", 0, "Safe Respawn");
            }
        });
        ui.add_space(8.0);

        ui.columns(2, |cols| {
            cols[0].group(|ui| {
                ui.label(egui::RichText::new(format!("Weapons ({})", self.catalog.weapons.len())).strong());
                ui.horizontal(|ui| {
                    ui.label("Search:");
                    ui.text_edit_singleline(&mut self.weapon_search);
                });
                let q = self.weapon_search.trim().to_ascii_lowercase();
                egui::ScrollArea::vertical().id_source("weapons_scroll").max_height(420.0).show(ui, |ui| {
                    for w in self.catalog.weapons.iter().filter(|w| q.is_empty() || w.name.to_ascii_lowercase().contains(&q) || w.cat.to_ascii_lowercase().contains(&q)).take(80) {
                        ui.horizontal(|ui| {
                            ui.label(&w.name);
                            ui.label(egui::RichText::new(&w.cat).small().color(egui::Color32::GRAY));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Give").clicked() {
                                    self.send_bridge_action("give_weapon", w.hash, &w.name);
                                }
                            });
                        });
                    }
                });
            });

            cols[1].group(|ui| {
                ui.label(egui::RichText::new(format!("Vehicles ({})", self.catalog.vehicles.len())).strong());
                ui.horizontal(|ui| {
                    ui.label("Search:");
                    ui.text_edit_singleline(&mut self.vehicle_search);
                });
                let q = self.vehicle_search.trim().to_ascii_lowercase();
                egui::ScrollArea::vertical().id_source("vehicles_scroll").max_height(420.0).show(ui, |ui| {
                    for v in self.catalog.vehicles.iter().filter(|v| q.is_empty() || v.name.to_ascii_lowercase().contains(&q) || v.cat.to_ascii_lowercase().contains(&q) || v.model.to_ascii_lowercase().contains(&q)).take(80) {
                        ui.horizontal(|ui| {
                            ui.label(&v.name);
                            ui.label(egui::RichText::new(&v.cat).small().color(egui::Color32::GRAY));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Spawn").clicked() {
                                    self.send_bridge_action("spawn_vehicle", v.hash, &v.name);
                                }
                            });
                        });
                    }
                });
            });
        });
    }

    fn page_console(&mut self, ui: &mut egui::Ui) {
        ui.heading("Console");
        ui.add_space(6.0);
        if ui.button("Clear").clicked() {
            self.logs.lock().unwrap().clear();
        }
        ui.add_space(6.0);
        egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
            let logs = self.logs.lock().unwrap();
            for line in logs.iter() {
                ui.monospace(line);
            }
        });
    }
}

impl eframe::App for RfoApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_children();
        self.ping_servers();
        self.poll_bridge_ipc();

        egui::TopBottomPanel::top("top").show(ctx, |ui| self.top_bar(ui));
        egui::TopBottomPanel::top("update").show(ctx, |ui| self.update_bar(ui));
        egui::SidePanel::left("nav").resizable(false).default_width(160.0).show(ctx, |ui| self.side_nav(ui));
        egui::CentralPanel::default().show(ctx, |ui| match self.page {
            Page::Home => self.page_home(ui),
            Page::Servers => self.page_servers(ui),
            Page::Armory => self.page_armory(ui),
            Page::Settings => self.page_settings(ui),
            Page::Console => self.page_console(ui),
        });

        ctx.request_repaint_after(Duration::from_millis(500));
    }
}

fn push_log(logs: &Mutex<Vec<String>>, line: String) {
    println!("{line}");
    if let Ok(mut g) = logs.lock() {
        g.push(line);
        if g.len() > 500 {
            let drain = g.len() - 500;
            g.drain(0..drain);
        }
    }
}

fn auto_detect_base_folder() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.to_path_buf());
            if let Some(parent) = dir.parent() {
                candidates.push(parent.to_path_buf());
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.clone());
        if let Some(parent) = cwd.parent() {
            candidates.push(parent.to_path_buf());
        }
    }
    for c in candidates {
        if c.join("Engine").join("bin").join("GTA VI.exe").exists()
            || c.join("Game").join("game_scarlett_master.exe").exists()
        {
            return Some(c);
        }
    }
    None
}

fn apply_base_folder(cfg: &mut RfoConfig, base: &Path) {
    let game = base.join("Game");
    let engine = base.join("Engine");
    cfg.game_root = game.display().to_string();
    cfg.engine_root = engine.display().to_string();
    cfg.game_exe = game.join("game_scarlett_master.exe").display().to_string();
    cfg.engine_exe = engine.join("bin").join("GTA VI.exe").display().to_string();
    cfg.smsm_loader = game.join("SMSM_Loader.exe").display().to_string();
    cfg.bindings_ini = game.join("bindings.ini").display().to_string();
    cfg.controls_ini = engine.join("controls.ini").display().to_string();
    cfg.optiscaler_ini = engine.join("bin").join("OptiScaler.ini").display().to_string();
    cfg.extra_dlls = vec![game.join("oden_modmenu.dll").display().to_string()];
}

fn default_config_path() -> PathBuf {
    // Prefer config next to the executable; fall back to cwd/config.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join("rfo.toml");
            if p.exists() { return p; }
        }
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let p = cwd.join("config").join("rfo.toml");
    if p.exists() { return p; }
    cwd.join("rfo.toml")
}

fn load_config(path: &Path) -> Result<RfoConfig> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let cfg: RfoConfig = toml::from_str(&text).context("parse toml")?;
    Ok(cfg)
}

/// The token proves ownership of the player name on the server, so losing it locks the player out.
fn reset_config(current: &RfoConfig) -> RfoConfig {
    RfoConfig {
        player_name: current.player_name.clone(),
        player_token: current.player_token.clone(),
        server_addr: current.server_addr.clone(),
        ..RfoConfig::default()
    }
}

/// Writes a sibling file and renames it over `path`, so a crash never leaves a cut-off rfo.toml.
fn save_config(path: &Path, cfg: &RfoConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).ok();
    }
    let text = toml::to_string_pretty(cfg).context("serialize toml")?;
    let new = update::stage(path, text.as_bytes())?;
    if let Err(e) = fs::rename(&new, path) {
        let _ = fs::remove_file(&new);
        return Err(e).with_context(|| format!("write {}", path.display()));
    }
    Ok(())
}

fn find_sibling_bin(name: &str) -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("."));
    let dir = exe.parent().unwrap_or_else(|| Path::new("."));
    let mut candidate = dir.join(name);
    if cfg!(windows) && candidate.extension().is_none() {
        candidate.set_extension("exe");
    }
    if candidate.exists() {
        return candidate;
    }
    // dev fallback: target/debug
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut dev = cwd.join("target").join("debug").join(name);
    if cfg!(windows) && dev.extension().is_none() {
        // for dll we keep .dll
        if !name.ends_with(".dll") {
            dev.set_extension("exe");
        }
    }
    dev
}

#[cfg(windows)]
fn inject_dll(pid: u32, dll_path: &Path) -> Result<()> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Diagnostics::Debug::WriteProcessMemory;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::Memory::{
        VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
    };
    use windows::Win32::System::Threading::{
        CreateRemoteThread, GetExitCodeThread, OpenProcess, WaitForSingleObject,
        PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_WRITE,
    };

    struct OwnedHandle(HANDLE);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    struct RemoteAlloc {
        proc: HANDLE,
        ptr: *mut core::ffi::c_void,
        can_free: bool,
    }
    impl Drop for RemoteAlloc {
        fn drop(&mut self) {
            if self.can_free && !self.ptr.is_null() && !self.proc.is_invalid() {
                unsafe {
                    let _ = VirtualFreeEx(self.proc, self.ptr, 0, MEM_RELEASE);
                }
            }
        }
    }

    unsafe {
        let access = PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION | PROCESS_VM_WRITE;
        let proc = OwnedHandle(OpenProcess(access, false, pid).context("OpenProcess failed")?);
        let dll_w: Vec<u16> = dll_path
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let size = dll_w.len() * 2;
        let raw_ptr = VirtualAllocEx(proc.0, None, size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if raw_ptr.is_null() {
            anyhow::bail!("VirtualAllocEx failed");
        }
        let mut remote = RemoteAlloc {
            proc: proc.0,
            ptr: raw_ptr,
            can_free: true,
        };

        WriteProcessMemory(proc.0, remote.ptr, dll_w.as_ptr() as *const _, size, None)
            .context("WriteProcessMemory failed")?;
        let kernel = GetModuleHandleW(windows::core::w!("kernel32.dll"))
            .context("GetModuleHandleW kernel32")?;
        let load_library = GetProcAddress(kernel, windows::core::s!("LoadLibraryW"))
            .context("GetProcAddress LoadLibraryW")?;

        let thread = OwnedHandle(
            CreateRemoteThread(
                proc.0,
                None,
                0,
                Some(std::mem::transmute(load_library)),
                Some(remote.ptr),
                0,
                None,
            )
            .context("CreateRemoteThread failed")?,
        );
        // Thread is now running inside target process; only free remote buffer once thread finishes!
        remote.can_free = false;
        let wait_res = WaitForSingleObject(thread.0, 10000);
        if wait_res == WAIT_OBJECT_0 {
            remote.can_free = true;
        }
        let mut exit_code: u32 = 0;
        let _ = GetExitCodeThread(thread.0, &mut exit_code);
        if wait_res != WAIT_OBJECT_0 {
            anyhow::bail!("LoadLibraryW remote thread timed out ({wait_res:?})");
        }
        if exit_code == 0 {
            anyhow::bail!("LoadLibraryW returned 0 inside target process");
        }
        Ok(())
    }
}

#[cfg(not(windows))]
fn inject_dll(_pid: u32, _dll_path: &Path) -> Result<()> {
    anyhow::bail!("DLL injection is only supported on Windows");
}

fn find_vodka_mods_dir() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let vodka = PathBuf::from(local).join("VODKA");
    if vodka.is_dir() {
        let mods = vodka.join("mods");
        let _ = fs::create_dir_all(&mods);
        return mods.is_dir().then_some(mods);
    }
    None
}

fn find_vodka_launcher_exe() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let exe = PathBuf::from(local).join("VODKA").join("vodka-launcher.exe");
    exe.is_file().then_some(exe)
}

#[cfg(windows)]
fn find_running_game_pids() -> Vec<(u32, String)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };

    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                let lower = name.to_ascii_lowercase();
                if lower == "gta vi.exe" || lower == "game_scarlett_master.exe" {
                    out.push((entry.th32ProcessID, name));
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

#[cfg(not(windows))]
fn find_running_game_pids() -> Vec<(u32, String)> {
    Vec::new()
}

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "rfo_launcher=info".into()),
        )
        .init();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 720.0])
            .with_min_inner_size([980.0, 620.0])
            .with_title("RFO Engine Launcher"),
        ..Default::default()
    };

    eframe::run_native(
        "RFO Engine",
        options,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            Box::new(RfoApp::new(cc))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> RfoConfig {
        RfoConfig {
            player_name: "Ali".into(),
            player_token: "tok-123".into(),
            server_addr: "203.0.113.7:30120".into(),
            game_root: "X:\\Custom".into(),
            extra_dlls: vec!["custom.dll".into()],
            ..RfoConfig::default()
        }
    }

    #[test]
    fn reset_keeps_identity_and_server() {
        let reset = reset_config(&config());
        assert_eq!(reset.player_name, "Ali");
        assert_eq!(reset.player_token, "tok-123");
        assert_eq!(reset.server_addr, "203.0.113.7:30120");
        assert_eq!(reset.game_root, RfoConfig::default().game_root);
        assert_eq!(reset.extra_dlls, RfoConfig::default().extra_dlls);
    }

    #[test]
    fn save_replaces_the_file_and_a_failed_save_keeps_the_old_one() {
        let dir = std::env::temp_dir().join(format!("rfo-config-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("rfo.toml");
        let names = || -> Vec<_> { fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect() };
        save_config(&path, &RfoConfig::default()).unwrap();
        save_config(&path, &config()).unwrap();
        assert_eq!(load_config(&path).unwrap().player_token, "tok-123");
        assert_eq!(names(), ["rfo.toml"]);

        // The staging name is taken by a folder, so the write cannot start.
        fs::create_dir(dir.join("rfo.toml.new")).unwrap();
        assert!(save_config(&path, &reset_config(&RfoConfig::default())).is_err());
        assert_eq!(load_config(&path).unwrap().player_token, "tok-123");
        let _ = fs::remove_dir_all(&dir);
    }
}
