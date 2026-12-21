# RFO Engine (Rust FiveM-style layer for GTA VI Scarlett build)

Built from extracted values in `D:\63ahg-rflop`.

## What this is
- `launcher/`  - FiveM-style desktop launcher (egui): Home / Servers / Settings / Console, launch game, start local server, inject DLLs.
- `server/`    - Real TCP multiplayer session server (tokio): hello/heartbeat/state/chat/snapshot, timeout reap, player list.
- `bridge/`    - In-game bridge DLL (cdylib): connects to server, sends state/heartbeat, logs to `%TEMP%\rfo-bridge.log`.
- `shared/`    - Protocol + extracted game values + config.
- `config/rfo.toml` - Extracted config (paths, identity, bindings, archives).

## Extracted source values (from D:\63ahg-rflop)
- Game: Grand Theft Auto VI (RockstarGamesInc.28872443D20A7 v1.0.2.1)
- TitleId: 7952987A  StoreId: 9NL3WWNZLZZN  MSAAppId: 000000004060F900
- Target: Scarlett, executable `game_scarlett_master.exe` (120,181,760 bytes), id GTAO
- Engine EXE: `Engine\bin\GTA VI.exe` (18,104,320 bytes)
- Default profile from launcher.log: console=series-s, frame_rate=60
- Cache/Data: `E:\GTA VI\Engine\cache` , `E:\GTA VI\Engine\data`
- RPF archives: anim, appdata0, audio, common, data, levels, movies, navmeshes, packs, script, shaders, textures
- Mods/tools present: SMSM_Loader.exe, oden_modmenu.dll, Arabic injector, OptiScaler

## Build (Windows, Rust stable)
```powershell
cd <repo>
cargo build --release
```

Outputs:
- `target\release\rfo-server.exe`
- `target\release\rfo-launcher.exe`
- `target\release\rfo_bridge.dll`

## Run online (host)
1. Start server:
   ```powershell
   .\target\release\rfo-server.exe 0.0.0.0:30120
   ```
2. Open firewall port 30120 TCP (host):
   ```powershell
   netsh advfirewall firewall add rule name="RFO Server 30120" dir=in action=allow protocol=TCP localport=30120
   ```
3. Share your public IP: `YOUR_IP:30120`.

## Run online (client)
1. Edit `config\rfo.toml`: set `server_addr = "HOST_PUBLIC_IP:30120"` and `player_name`.
2. Run launcher:
   ```powershell
   .\target\release\rfo-launcher.exe
   ```
3. In Servers, select the host server. Press **PLAY**.
4. Launcher launches `Engine\bin\GTA VI.exe` (fallback to game exe), then injects `rfo_bridge.dll` (+ any extra DLLs).

## Manual bridge injection (if you launch game yourself)
- Use any injector to inject `target\release\rfo_bridge.dll` into `GTA VI.exe` / `game_scarlett_master.exe`.
- Bridge reads `rfo.toml` (cwd/config/default path) and logs to `%TEMP%\rfo-bridge.log`.

## Important note (the one named hole)
`bridge/src/lib.rs` has a named offset block. GTA VI Scarlett build memory offsets (local player position/heading/health) are not hard-coded because they change per build. Fill them with a Cheat Engine pointer scan (module-relative) for `game_scarlett_master.exe` v1.0.2.1, then rebuild the bridge. Until then the network/session layer works, but player world position reads return the safe default.

## Dev quick run
```powershell
# terminal 1
cargo run -p rfo-server -- 0.0.0.0:30120
# terminal 2
cargo run -p rfo-launcher
```
