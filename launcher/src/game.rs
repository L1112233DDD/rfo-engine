//! Finding the game, putting the bridge in place, starting it and talking to the bridge.

use crate::join::{BridgeStatus, Failure};
use crate::config;
use anyhow::{Context, Result};
use rfo_shared::{RfoConfig, LOCAL_IPC_PORT};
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

pub fn is_running() -> bool {
    processes().iter().any(|(_, n)| GAME_PROCESSES.contains(&n.as_str()))
}

pub fn vodka_launcher_open() -> bool {
    processes().iter().any(|(_, n)| n == VODKA_LAUNCHER)
}

/// VODKA's own switch for native mods; the bridge is one. Only read, never written.
pub fn native_mods_off() -> bool {
    let Some(roaming) = std::env::var_os("APPDATA") else { return false };
    let file = PathBuf::from(roaming).join("app.skuza.vodka").join("launcher-config.json");
    fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["launch"]["disableNativeMods"].as_bool())
        .unwrap_or(false)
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

/// Files that were off or absent before a join, to be switched off afterwards.
#[derive(Debug, Default)]
pub struct Enabled(Vec<PathBuf>);

fn disabled_name(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".disabled");
    path.with_file_name(name)
}

impl Enabled {
    fn enable(&mut self, path: PathBuf) -> std::io::Result<()> {
        let off = disabled_name(&path);
        if !path.exists() && off.exists() {
            fs::rename(off, &path)?;
            self.0.push(path);
        }
        Ok(())
    }

    /// Single player stays as the player had it.
    pub fn restore(&mut self) {
        for path in self.0.drain(..) {
            let off = disabled_name(&path);
            if path.exists() && !off.exists() {
                let _ = fs::rename(&path, off);
            }
        }
    }
}

/// Copies the bridge and its settings into the mods folder. `from` holds the launcher's files.
pub fn install(root: &Path, from: &Path, cfg: &RfoConfig, enabled: &mut Enabled) -> Result<(), Failure> {
    let mods = root.join("mods");
    let fail = |e: anyhow::Error| Failure::new("E05", format!("{e:#}"));
    let bridge = fs::read(from.join("rfo_bridge.dll")).map_err(|e| Failure::new("E04", format!("rfo_bridge.dll: {e}")))?;
    fs::create_dir_all(&mods).context("create mods folder").map_err(fail)?;
    let (asi, hook) = (mods.join(BRIDGE_ASI), mods.join(VICEHOOK));
    for path in [&asi, &hook] {
        enabled.enable(path.clone()).with_context(|| format!("enable {}", path.display())).map_err(fail)?;
    }
    let new = [&asi, &hook].into_iter().filter(|p| !p.exists()).cloned().collect::<Vec<_>>();
    if fs::read(&asi).ok().as_deref() != Some(&bridge) {
        config::replace(&asi, &bridge).map_err(fail)?;
    }
    for (name, target) in [(VICEHOOK, hook), ("hid.dll", root.join("hid.dll"))] {
        let source = from.join(name);
        if source.is_file() && !target.exists() {
            fs::copy(&source, &target).with_context(|| format!("copy {}", target.display())).map_err(fail)?;
        }
    }
    enabled.0.extend(new);
    config::save(&mods.join("rfo.toml"), cfg).map_err(fail)
}

pub fn start_vodka(root: &Path) -> Result<(), Failure> {
    let exe = root.join(VODKA_LAUNCHER);
    // Its "quick play" shortcut: starts the game with the player's own VODKA settings. A version
    // without it opens its window, where the player presses Play.
    Command::new(&exe)
        .arg("--play")
        .current_dir(root)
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
        from: PathBuf,
    }
    impl Setup {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("rfo-game-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            let (root, from) = (dir.join("VODKA"), dir.join("app"));
            fs::create_dir_all(root.join("mods")).unwrap();
            fs::create_dir_all(&from).unwrap();
            fs::write(from.join("rfo_bridge.dll"), b"new bridge").unwrap();
            Self { dir, root, from }
        }
        fn mods(&self) -> Vec<String> {
            let mut n: Vec<_> = fs::read_dir(self.root.join("mods"))
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            n.sort();
            n
        }
    }
    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn a_join_switches_the_mod_on_and_leaving_switches_it_off_again() {
        let s = Setup::new("toggle");
        let mods = s.root.join("mods");
        fs::write(mods.join("rfo_bridge.asi.disabled"), b"old bridge").unwrap();
        fs::write(mods.join("ViceHook.dll.disabled"), b"hook").unwrap();
        fs::write(mods.join("Other.asi.disabled"), b"other").unwrap();
        let cfg = RfoConfig { server_addr: "play.example.com:30120".into(), ..RfoConfig::default() };
        let mut enabled = Enabled::default();
        install(&s.root, &s.from, &cfg, &mut enabled).unwrap();
        assert_eq!(s.mods(), ["Other.asi.disabled", "ViceHook.dll", "rfo.toml", "rfo_bridge.asi"]);
        assert_eq!(fs::read(mods.join("rfo_bridge.asi")).unwrap(), b"new bridge");
        assert_eq!(config::load(&mods.join("rfo.toml")).unwrap().server_addr, "play.example.com:30120");
        enabled.restore();
        assert_eq!(s.mods(), ["Other.asi.disabled", "ViceHook.dll.disabled", "rfo.toml", "rfo_bridge.asi.disabled"]);
    }

    #[test]
    fn a_mod_that_was_on_stays_on_and_a_new_one_goes_off() {
        let s = Setup::new("fresh");
        fs::write(s.from.join("ViceHook.dll"), b"hook").unwrap();
        fs::write(s.from.join("hid.dll"), b"hid").unwrap();
        fs::write(s.root.join("hid.dll"), b"player's own").unwrap();
        fs::write(s.root.join("mods").join("rfo_bridge.asi"), b"old bridge").unwrap();
        let mut enabled = Enabled::default();
        install(&s.root, &s.from, &RfoConfig::default(), &mut enabled).unwrap();
        enabled.restore();
        assert_eq!(s.mods(), ["ViceHook.dll.disabled", "rfo.toml", "rfo_bridge.asi"]);
        assert_eq!(fs::read(s.root.join("hid.dll")).unwrap(), b"player's own");

        fs::remove_file(s.from.join("rfo_bridge.dll")).unwrap();
        assert_eq!(install(&s.root, &s.from, &RfoConfig::default(), &mut enabled).unwrap_err().code, "E04");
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
