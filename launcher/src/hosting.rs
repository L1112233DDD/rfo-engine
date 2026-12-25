//! The server on this computer (`rfo-server.exe` next to the launcher), without a console window.

use anyhow::{Context, Result};
use std::io::{BufRead, BufReader, Read};
use std::net::{IpAddr, UdpSocket};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::System::Console::{
    AttachConsole, FreeConsole, GenerateConsoleCtrlEvent, GetStdHandle, SetConsoleCtrlHandler, SetStdHandle, CTRL_C_EVENT,
    STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

/// The server writes its saved state after Ctrl+C.
const SAVE_TIME: Duration = Duration::from_secs(8);

pub struct Host {
    child: Child,
    pub port: u16,
}

pub fn server_exe(dir: &Path) -> Option<PathBuf> {
    Some(dir.join("rfo-server.exe")).filter(|p| p.is_file())
}

/// The address friends on the same network use. Sends nothing: it only asks for a route.
pub fn lan_ip() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    socket.local_addr().ok().map(|a| a.ip()).filter(|ip| !ip.is_unspecified() && !ip.is_loopback())
}

impl Host {
    pub fn start(
        exe: &Path,
        port: u16,
        name: &str,
        owner: &str,
        realm: &str,
        log: impl Fn(String) + Clone + Send + 'static,
    ) -> Result<Self> {
        // A launcher started from some shells ignores Ctrl+C and would pass that on; see `stop`.
        unsafe {
            let _ = SetConsoleCtrlHandler(None, false);
        }
        let mut cmd = Command::new(exe);
        cmd.arg(format!("0.0.0.0:{port}"))
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW.0);
        // The control panel stays on this computer unless the player set it up otherwise.
        for (key, value) in [
            ("RFO_SERVER_NAME", name),
            ("RFO_ADMIN_CLAIM", owner),
            ("RFO_REALM", realm),
            ("RFO_WEB_BIND", "127.0.0.1:30121"),
        ] {
            if std::env::var_os(key).is_none() {
                cmd.env(key, value);
            }
        }
        if let Some(dir) = exe.parent().filter(|d| d.join("resources").is_dir()) {
            cmd.current_dir(dir);
        }
        let mut child = cmd.spawn().with_context(|| format!("start {}", exe.display()))?;
        let pipes: [Option<Box<dyn Read + Send>>; 2] =
            [child.stdout.take().map(|p| Box::new(p) as _), child.stderr.take().map(|p| Box::new(p) as _)];
        for pipe in pipes.into_iter().flatten() {
            let log = log.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(pipe);
                let mut line = Vec::new();
                // By bytes: one line that is not UTF-8 must not end the reading and block the server.
                while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                    log(format!("[server] {}", String::from_utf8_lossy(&line).trim_end()));
                    line.clear();
                }
            });
        }
        Ok(Self { child, port })
    }

    pub fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Lets the server save. False when it had to be ended by force.
    pub fn stop(mut self) -> bool {
        let asked = send_ctrl_c(self.child.id());
        let deadline = Instant::now() + if asked { SAVE_TIME } else { Duration::ZERO };
        while self.running() {
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }
}

/// The server has a hidden console of its own; joining it for a moment is the way to press Ctrl+C there.
fn send_ctrl_c(pid: u32) -> bool {
    static CONSOLE: Mutex<()> = Mutex::new(());
    let _one = CONSOLE.lock();
    unsafe {
        let own = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|id| (id, GetStdHandle(id).unwrap_or_default()));
        let _ = FreeConsole();
        if AttachConsole(pid).is_err() {
            return false;
        }
        let _ = SetConsoleCtrlHandler(None, true);
        let sent = GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0).is_ok();
        let _ = FreeConsole();
        // Attaching put that console's handles in place. They are dead now, and with them no program starts.
        for (id, handle) in own {
            let _ = SetStdHandle(id, handle);
        }
        // Children started later would inherit "ignore Ctrl+C"; the event needs a moment to pass first.
        std::thread::sleep(Duration::from_millis(200));
        let _ = SetConsoleCtrlHandler(None, false);
        sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HANDLE;

    #[test]
    fn programs_still_start_after_a_server_was_stopped() {
        let ids = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
        let before = ids.map(|id| unsafe { GetStdHandle(id) }.unwrap_or_default());
        // The launcher is a windowed program: it has none of its own.
        for id in ids {
            unsafe { SetStdHandle(id, HANDLE::default()) }.unwrap();
        }
        let mut server = Command::new("ping").args(["-n", "30", "127.0.0.1"]).creation_flags(CREATE_NO_WINDOW.0).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let asked = send_ctrl_c(server.id());
        let next = Command::new("cmd").args(["/c", "exit"]).creation_flags(CREATE_NO_WINDOW.0).status();
        for (id, handle) in ids.into_iter().zip(before) {
            unsafe { SetStdHandle(id, handle) }.unwrap();
        }
        let _ = server.kill();
        let _ = server.wait();
        assert!(asked);
        assert!(next.is_ok_and(|s| s.success()));
    }
}
