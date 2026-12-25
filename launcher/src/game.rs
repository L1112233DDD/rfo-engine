//! Finding the game, putting the bridge in place, starting it and talking to the bridge.

use crate::join::{BridgeStatus, Failure};
use crate::config;
use anyhow::{Context, Result};
use rfo_shared::{RfoConfig, LOCAL_IPC_PORT};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const GAME_PROCESSES: [&str; 3] = ["vodka.exe", "gta vi.exe", "game_scarlett_master.exe"];
const VODKA_LAUNCHER: &str = "vodka-launcher.exe";
const BRIDGE_ASI: &str = "rfo_bridge.asi";
const VICEHOOK: &str = "ViceHook.dll";
/// An empty file of this name makes VODKA's launcher keep its settings beside itself.
const PORTABLE: &str = "vodka-portable.txt";
const SETTINGS: &str = "launcher-config.json";

pub fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(|| ".".into())
}

pub fn vodka_root() -> Option<PathBuf> {
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("VODKA");
    root.is_dir().then_some(root)
}

pub fn vodka_mods() -> Option<PathBuf> {
    vodka_root().map(|r| r.join("mods"))
}

fn processes() -> Vec<(u32, String)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut entry).is_ok();
        while more {
            let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            out.push((entry.th32ProcessID, String::from_utf16_lossy(&entry.szExeFile[..end]).to_ascii_lowercase()));
            more = Process32NextW(snap, &mut entry).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

pub fn is_game_process(name: &str) -> bool {
    GAME_PROCESSES.contains(&name.to_ascii_lowercase().as_str())
}

pub fn is_running() -> bool {
    processes().iter().any(|(_, n)| is_game_process(n))
}

pub fn vodka_launcher_open() -> bool {
    processes().iter().any(|(_, n)| n == VODKA_LAUNCHER)
}

/// VODKA's launcher runs once per player and an open one swallows the start of ours. Our own copy
/// left from an earlier join is closed; the player's window is theirs to close.
pub fn free_the_starter(play: &Path) -> Result<(), Failure> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::*;
    let ours = play.join(VODKA_LAUNCHER);
    let mut theirs = false;
    for (pid, _) in processes().into_iter().filter(|(_, n)| n == VODKA_LAUNCHER) {
        unsafe {
            let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
            // One that cannot be opened was started as administrator, so not by us.
            let Ok(process) = OpenProcess(access, false, pid) else {
                theirs = true;
                continue;
            };
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let named = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len);
            let path = PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]));
            if named.is_ok() && same_file(&path, &ours) {
                let _ = TerminateProcess(process, 0);
                WaitForSingleObject(process, 5_000);
            } else {
                theirs = true;
            }
            let _ = CloseHandle(process);
        }
    }
    if theirs { Err(Failure::new("E12", "")) } else { Ok(()) }
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Where VODKA keeps its settings: beside itself when portable, else in the player's profile.
fn vodka_settings_dir(root: &Path) -> Option<PathBuf> {
    if root.join(PORTABLE).is_file() {
        return Some(root.to_path_buf());
    }
    std::env::var_os("APPDATA").map(|r| PathBuf::from(r).join("app.skuza.vodka"))
}

/// The folder that holds `Game` and `Engine`, from the folder itself or one of those two.
pub fn base_folder(picked: &Path) -> Option<PathBuf> {
    let holds = |p: &Path| {
        p.join("Game").join("game_scarlett_master.exe").is_file() || p.join("Engine").join("bin").join("GTA VI.exe").is_file()
    };
    [Some(picked), picked.parent()].into_iter().flatten().find(|p| holds(p)).map(Path::to_path_buf)
}

pub fn detect_base_folder() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok();
    [Some(exe_dir()), cwd].into_iter().flatten().find_map(|d| base_folder(&d))
}

pub fn apply_base_folder(cfg: &mut RfoConfig, base: &Path) {
    let game = base.join("Game");
    let engine = base.join("Engine");
    let text = |p: PathBuf| p.display().to_string();
    cfg.game_root = text(game.clone());
    cfg.engine_root = text(engine.clone());
    cfg.game_exe = text(game.join("game_scarlett_master.exe"));
    cfg.engine_exe = text(engine.join("bin").join("GTA VI.exe"));
    cfg.smsm_loader = text(game.join("SMSM_Loader.exe"));
    cfg.bindings_ini = text(game.join("bindings.ini"));
    cfg.controls_ini = text(engine.join("controls.ini"));
    cfg.optiscaler_ini = text(engine.join("bin").join("OptiScaler.ini"));
    cfg.extra_dlls = vec![text(game.join("oden_modmenu.dll"))];
}

/// The player's VODKA settings with our mods folder in them. Saves and shader caches stay where
/// the player's own VODKA has them.
fn play_settings(theirs: Option<Value>, root: &Path, settings: &Path, mods: &Path, cfg: &RfoConfig) -> Value {
    let mut all = theirs.filter(Value::is_object).unwrap_or_else(|| json!({}));
    for part in ["paths", "launch"] {
        if !all[part].is_object() {
            all[part] = json!({});
        }
    }
    let text = |p: PathBuf| p.display().to_string();
    for (key, default) in [
        ("larpExe", text(root.join("vodka.exe"))),
        ("dataDir", text(settings.join("data"))),
        ("cacheDir", text(settings.join("cache"))),
        ("gameDir", cfg.game_root.clone()),
    ] {
        // An empty one means "beside the launcher", which is another folder for our copy.
        if all["paths"][key].as_str().is_none_or(|v| v.trim().is_empty()) {
            all["paths"][key] = default.into();
        }
    }
    all["paths"]["modsDir"] = text(mods.to_path_buf()).into();
    all["launch"]["disableNativeMods"] = false.into();
    all
}

fn put(target: &Path, data: &[u8]) -> Result<()> {
    if fs::read(target).ok().as_deref() == Some(data) {
        return Ok(());
    }
    config::replace(target, data)
}

/// Builds the folder a server is played from: a copy of VODKA's launcher with settings of its own
/// and the mods for the server. VODKA and the game are only read. `from` holds the launcher's files.
pub fn install(root: &Path, from: &Path, play: &Path, cfg: &RfoConfig) -> Result<(), Failure> {
    install_with(root, vodka_settings_dir(root).as_deref().unwrap_or(root), from, play, cfg)
}

fn install_with(root: &Path, settings: &Path, from: &Path, play: &Path, cfg: &RfoConfig) -> Result<(), Failure> {
    let missing = |name: &str, e: std::io::Error| Failure::new("E04", format!("{name}: {e}"));
    let bridge = fs::read(from.join("rfo_bridge.dll")).map_err(|e| missing("rfo_bridge.dll", e))?;
    let starter = fs::read(root.join(VODKA_LAUNCHER)).map_err(|e| missing(VODKA_LAUNCHER, e))?;
    let (mods, their_mods) = (play.join("mods"), root.join("mods"));
    let hook = [their_mods.join(VICEHOOK), their_mods.join("ViceHook.dll.disabled"), from.join(VICEHOOK), mods.join(VICEHOOK)]
        .iter()
        .find_map(|p| fs::read(p).ok())
        .ok_or_else(|| Failure::new("E04", VICEHOOK))?;
    let theirs = fs::read(settings.join(SETTINGS)).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let write = || -> Result<()> {
        fs::create_dir_all(&mods).context("create mods folder")?;
        put(&play.join(VODKA_LAUNCHER), &starter)?;
        put(&play.join(PORTABLE), b"")?;
        put(&play.join(SETTINGS), &serde_json::to_vec_pretty(&play_settings(theirs, root, settings, &mods, cfg))?)?;
        put(&mods.join(VICEHOOK), &hook)?;
        put(&mods.join(BRIDGE_ASI), &bridge)?;
        config::save(&mods.join("rfo.toml"), cfg)
    };
    write().map_err(|e| Failure::new("E05", format!("{e:#}")))
}

pub fn start_vodka(play: &Path) -> Result<(), Failure> {
    let exe = play.join(VODKA_LAUNCHER);
    // Its "quick play" shortcut: starts the game with the player's own VODKA settings. A version
    // without it opens its window, where the player presses Play.
    Command::new(&exe)
        .arg("--play")
        .current_dir(play)
        // Without this VODKA loads the mods beside vodka.exe as well.
        .env("LARP_MODS_DIR_ONLY", "1")
        // Its window is a WebView2 page too. With this launcher's folder it would hold that
        // folder under other options, and the launcher could not open again (0x8007139F).
        .env_remove("WEBVIEW2_USER_DATA_FOLDER")
        .env_remove("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS")
        .spawn()
        .map(drop)
        .map_err(|e| Failure::new("E06", format!("{}: {e}", exe.display())))
}

/// Without VODKA: starts the engine itself and injects the bridge.
pub fn start_engine(cfg: &RfoConfig, config_path: &Path, log: &dyn Fn(String)) -> Result<(), Failure> {
    let engine_exe = PathBuf::from(&cfg.engine_exe);
    let has_engine = engine_exe.is_file();
    let target = if has_engine { engine_exe } else { PathBuf::from(&cfg.game_exe) };
    if !target.is_file() {
        return Err(Failure::new("E03", target.display().to_string()));
    }
    let bridge = exe_dir().join("rfo_bridge.dll");
    if cfg.auto_inject_bridge && !bridge.is_file() {
        return Err(Failure::new("E04", bridge.display().to_string()));
    }
    let root = PathBuf::from(&cfg.engine_root);
    let mut cmd = Command::new(&target);
    if has_engine {
        for dir in ["cache", "data", "logs"] {
            let _ = fs::create_dir_all(root.join(dir));
        }
        cmd.current_dir(&root)
            .args(["run", &cfg.game_exe, "--execute", "--console", "series-s", "--", "-skipToIIS"])
            .env("LARP_CACHE_DIR", root.join("cache"))
            .env("LARP_DATA_DIR", root.join("data"))
            .env("LARP_DLSS_PATH", root.join("bin").join("dlss"))
            .env("LARP_FSR_PATH", root.join("bin").join("fsr"))
            .env("LARP_DS_TRIGGERS", "1")
            .env("LARP_PROMPTS", "auto")
            .env("LARP_TRAINER", "1")
            .env("LARP_CORES", "free")
            .env("LARP_FRAME_RATE", "60");
    } else {
        cmd.current_dir(target.parent().unwrap_or(Path::new(".")));
    }
    cmd.env("RFO_CONFIG_PATH", config_path);
    let child = cmd.spawn().map_err(|e| Failure::new("E06", format!("{}: {e}", target.display())))?;
    std::thread::sleep(Duration::from_millis(2500));
    if cfg.auto_inject_bridge {
        inject_dll(child.id(), &bridge).map_err(|e| Failure::new("E06", format!("rfo_bridge.dll: {e:#}")))?;
        log("bridge injected".into());
    }
    for dll in cfg.extra_dlls.iter().map(PathBuf::from).filter(|p| p.is_file()) {
        match inject_dll(child.id(), &dll) {
            Ok(()) => log(format!("injected {}", dll.display())),
            Err(e) => log(format!("inject failed {}: {e:#}", dll.display())),
        }
    }
    Ok(())
}

fn ipc(line: &serde_json::Value) -> Option<String> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, LOCAL_IPC_PORT));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(250)).ok()?;
    stream.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    stream.set_write_timeout(Some(Duration::from_millis(500))).ok()?;
    writeln!(stream, "{line}").ok()?;
    let mut answer = String::new();
    BufReader::new(stream.take(4096)).read_line(&mut answer).ok()?;
    Some(answer)
}

pub fn bridge_status() -> Option<BridgeStatus> {
    serde_json::from_str(&ipc(&serde_json::json!({ "cmd": "status" }))?).ok()
}

fn inject_dll(pid: u32, dll_path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Diagnostics::Debug::WriteProcessMemory;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::Memory::*;
    use windows::Win32::System::Threading::*;

    struct OwnedHandle(HANDLE);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    unsafe {
        let access = PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION | PROCESS_VM_WRITE;
        let proc = OwnedHandle(OpenProcess(access, false, pid).context("OpenProcess")?);
        let path: Vec<u16> = dll_path.as_os_str().encode_wide().chain([0]).collect();
        let size = path.len() * 2;
        let remote = VirtualAllocEx(proc.0, None, size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        anyhow::ensure!(!remote.is_null(), "VirtualAllocEx failed");
        let run = || -> Result<(OwnedHandle, bool)> {
            WriteProcessMemory(proc.0, remote, path.as_ptr().cast(), size, None).context("WriteProcessMemory")?;
            let kernel = GetModuleHandleW(windows::core::w!("kernel32.dll")).context("GetModuleHandleW")?;
            let load = GetProcAddress(kernel, windows::core::s!("LoadLibraryW")).context("GetProcAddress")?;
            // LoadLibraryW takes one pointer and returns 32 usable bits, like a thread procedure.
            let entry: LPTHREAD_START_ROUTINE = Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
            >(load));
            let thread = OwnedHandle(
                CreateRemoteThread(proc.0, None, 0, entry, Some(remote), 0, None).context("CreateRemoteThread")?,
            );
            let done = WaitForSingleObject(thread.0, 10_000) == WAIT_OBJECT_0;
            Ok((thread, done))
        };
        let result = run();
        // A thread that is still running may read the path.
        if !matches!(result, Ok((_, false))) {
            let _ = VirtualFreeEx(proc.0, remote, 0, MEM_RELEASE);
        }
        let (thread, done) = result?;
        anyhow::ensure!(done, "LoadLibraryW timed out");
        let mut code = 0;
        GetExitCodeThread(thread.0, &mut code).context("GetExitCodeThread")?;
        anyhow::ensure!(code != 0, "LoadLibraryW failed in the game");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Setup {
        dir: PathBuf,
        root: PathBuf,
        settings: PathBuf,
        from: PathBuf,
        play: PathBuf,
    }
    impl Setup {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("rfo-game-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            let s = Self {
                root: dir.join("VODKA"),
                settings: dir.join("settings"),
                from: dir.join("app"),
                play: dir.join("play"),
                dir,
            };
            for d in [&s.root.join("mods"), &s.settings, &s.from] {
                fs::create_dir_all(d).unwrap();
            }
            fs::write(s.root.join(VODKA_LAUNCHER), b"vodka 1").unwrap();
            fs::write(s.from.join("rfo_bridge.dll"), b"new bridge").unwrap();
            s
        }
        fn install(&self, cfg: &RfoConfig) -> Result<(), Failure> {
            install_with(&self.root, &self.settings, &self.from, &self.play, cfg)
        }
        fn settings(&self) -> Value {
            serde_json::from_slice(&fs::read(self.play.join(SETTINGS)).unwrap()).unwrap()
        }
    }
    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn all_files(dir: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
        let mut out = Vec::new();
        for e in fs::read_dir(dir).unwrap().map(|e| e.unwrap()) {
            match e.path() {
                p if p.is_dir() => out.extend(all_files(&p)),
                p => out.push((p.clone(), fs::read(&p).unwrap(), e.metadata().unwrap().modified().unwrap())),
            }
        }
        out.sort();
        out
    }

    #[test]
    fn a_join_changes_nothing_in_vodka() {
        let s = Setup::new("untouched");
        let mods = s.root.join("mods");
        fs::write(mods.join("rfo_bridge.asi.disabled"), b"old bridge").unwrap();
        fs::write(mods.join("ViceHook.dll.disabled"), b"hook").unwrap();
        fs::write(mods.join("Other.asi"), b"other").unwrap();
        fs::write(s.settings.join(SETTINGS), br#"{"theme":"ember","paths":{"dataDir":"S:\\saves","modsDir":""},"launch":{"disableNativeMods":true,"vsync":1}}"#).unwrap();
        let before = (all_files(&s.root), all_files(&s.settings));
        let servers = vec![rfo_shared::ServerEntry { name: "سيرفر".into(), addr: "play.example.com:30120".into() }];
        let cfg = RfoConfig {
            server_addr: "play.example.com:30120".into(),
            game_root: "G:\\Game".into(),
            servers: servers.clone(),
            sync_clothing: false,
            ..RfoConfig::default()
        };
        s.install(&cfg).unwrap();
        assert_eq!((all_files(&s.root), all_files(&s.settings)), before);

        let ours = s.play.join("mods");
        let mut names: Vec<_> = fs::read_dir(&ours).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["ViceHook.dll", "rfo.toml", "rfo_bridge.asi"]);
        assert_eq!(fs::read(ours.join(BRIDGE_ASI)).unwrap(), b"new bridge");
        let written = config::load(&ours.join("rfo.toml")).unwrap();
        assert_eq!((written.server_addr.as_str(), written.sync_clothing), ("play.example.com:30120", false));
        assert_eq!(written.servers, servers);
        let v = s.settings();
        assert_eq!((v["theme"].as_str(), v["launch"]["vsync"].as_i64()), (Some("ember"), Some(1)));
        assert_eq!(v["launch"]["disableNativeMods"], false);
        assert_eq!(v["paths"]["dataDir"], "S:\\saves");
        assert_eq!(v["paths"]["cacheDir"], s.settings.join("cache").display().to_string());
        assert_eq!(v["paths"]["larpExe"], s.root.join("vodka.exe").display().to_string());
        assert_eq!(v["paths"]["modsDir"], ours.display().to_string());
        assert_eq!(v["paths"]["gameDir"], "G:\\Game");
        assert!(s.play.join(PORTABLE).is_file());
    }

    #[test]
    fn a_newer_vodka_reaches_our_copy_and_missing_files_are_named() {
        let s = Setup::new("fresh");
        let cfg = RfoConfig::default();
        let failure = s.install(&cfg).unwrap_err();
        assert_eq!((failure.code, failure.detail.as_str()), ("E04", VICEHOOK));
        assert!(!s.play.exists());

        fs::write(s.from.join(VICEHOOK), b"shipped hook").unwrap();
        s.install(&cfg).unwrap();
        fs::write(s.root.join(VODKA_LAUNCHER), b"vodka 2").unwrap();
        fs::write(s.root.join("mods").join(VICEHOOK), b"their hook").unwrap();
        s.install(&cfg).unwrap();
        assert_eq!(fs::read(s.play.join(VODKA_LAUNCHER)).unwrap(), b"vodka 2");
        assert_eq!(fs::read(s.play.join("mods").join(VICEHOOK)).unwrap(), b"their hook");

        fs::remove_file(s.from.join("rfo_bridge.dll")).unwrap();
        assert_eq!(s.install(&cfg).unwrap_err().code, "E04");
    }

    #[test]
    fn the_base_folder_is_found_from_any_of_its_folders() {
        let s = Setup::new("base");
        let game = s.dir.join("Game");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("game_scarlett_master.exe"), b"").unwrap();
        assert_eq!(base_folder(&s.dir).as_deref(), Some(s.dir.as_path()));
        assert_eq!(base_folder(&game).as_deref(), Some(s.dir.as_path()));
        assert_eq!(base_folder(&s.root.join("mods")), None);
    }
}
