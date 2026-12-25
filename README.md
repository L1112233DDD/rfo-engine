# RFO Engine (Rust FiveM-style layer for GTA VI Scarlett build)

Built from extracted values in `D:\63ahg-rflop`.

## What this is
- `launcher/`  - FiveM-style desktop launcher (WebView2 page, Arabic and English): server list with live players and ping, favourites, history, friends (by player name, seen on your saved servers), dark and light theme, direct connect, `rfo://` invites, staged join, local server, signed self-update.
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

What launchers show about the server comes from `GET /info.json` on the game port. Set it with `RFO_SERVER_NAME`, `RFO_SERVER_DESC`, `RFO_SERVER_TAGS` (comma separated) and `RFO_SERVER_DISCORD` (an invite link).

The loading screen shows the name, the description and, when set:

| Variable | What it is |
|---|---|
| `RFO_SERVER_TITLE` | one line under the logo, up to 60 characters |
| `RFO_SERVER_TIPS` | up to 6 tips with `\|` between them, up to 140 characters each, shown one after another |
| `RFO_SERVER_COLORS` | up to 3 colours as `#RRGGBB` with commas between them: the sky, the horizon, the sun. Leave one empty to keep the usual one |

Without a database (`RFO_DB_URL`) the server forgets accounts, messages and saved looks when it stops. With a fixed text of your own in `RFO_REALM` (up to 64 characters), a name and its password still open the same account after a restart. The launcher sets one for the server it hosts.

## Run online (client)
1. Run launcher:
   ```powershell
   .\target\release\rfo-launcher.exe
   ```
2. Set your name in Settings, then type `HOST_PUBLIC_IP:30120` or paste an invite link and press **Connect**.
3. With VODKA installed the game starts through it with your VODKA settings and saves. The launcher keeps the server's mods in its own folder, `%LOCALAPPDATA%\RFO Engine\play`, and writes nothing into VODKA or the game. Your single player mods are not loaded on servers. Close the VODKA window before joining. If only the VODKA window opens, press **Play** there.
4. Without VODKA it starts `Engine\bin\GTA VI.exe` (fallback to game exe) and injects `rfo_bridge.dll` (+ any extra DLLs).

## Manual bridge injection (if you launch game yourself)
- Use any injector to inject `target\release\rfo_bridge.dll` into `GTA VI.exe` / `game_scarlett_master.exe`.
- Bridge reads `rfo.toml` (cwd/config/default path) and logs to `%TEMP%\rfo-bridge.log`.

## Important note (the one named hole)
`bridge/src/lib.rs` has a named offset block. GTA VI Scarlett build memory offsets (local player position/heading/health) are not hard-coded because they change per build. Fill them with a Cheat Engine pointer scan (module-relative) for `game_scarlett_master.exe` v1.0.2.1, then rebuild the bridge. Until then the network/session layer works, but player world position reads return the safe default.

## Tests
```powershell
cargo test --workspace
```

Every menu also runs without the game: the scenes in `bridge/gallery/*.lua` play the real scripts of `resources/` frame by frame and
fail when a script raises an error, draws nonsense or takes too long.

| Variable | For `cargo test -p rfo-bridge gallery` |
|---|---|
| `RFO_SCENES` | runs only the scenes with this in their name |
| `RFO_GALLERY` | a folder for what the scenes drew, one JSON file each |
| `RFO_OLD=1` | plays them as on a bridge from before 0.3.0, without shapes and movements |

## Dev quick run
```powershell
# terminal 1
cargo run -p rfo-server -- 0.0.0.0:30120
# terminal 2
cargo run -p rfo-launcher
```
