# RFO Engine — Lua 5.4 Resource System (`server` vs `client`)

Every script in `resources/<resource_name>/` is a self-contained resource defined by `resource.toml` with strict separation between **Server** and **Client**:

```text
resources/
  my_script/
    resource.toml
    server/
      main.lua      <-- Runs ONLY on EU VPS (rfo-server). Never sent to clients!
    client/
      main.lua      <-- Streamed over TCP to rfo_bridge.asi Client Lua 5.4 VM!
```

## `resource.toml`
```toml
name = "my_script"
server_scripts = ["server/main.lua"]
client_scripts = ["client/main.lua"]
```

## Shared UI kit (`00_ui_kit`)
All client scripts share one Lua state and load in folder-name order. `00_ui_kit` loads first and defines `rfo_ui`
(palette, spacing, bidi-safe `text`, `panel`, `head`, `row`, `page`, `hints`, `toast`). Draw Arabic text with `rfo_ui.text`, not `ui.draw_text`.

## Server-Side Lua 5.4 API (`rfo.side == "server"`)
- `rfo.log(msg)`
- `rfo.broadcast(text)`
- `rfo.player_count() -> integer`
- `rfo.get_role(player_id) -> "admin" | "moderator" | "vip" | "player"`
- `rfo.emit_client(player_id, event, payload)`
- `rfo.emit_all_clients(event, payload)`
- `rfo.exec_client_action(player_id, kind, hash, label)`
- `rfo.on_net(event, function(player_id, player_name, payload) ... end)`
- `rfo.on_join(function(player_id, player_name) ... end)`
- `rfo.on_leave(function(player_id, player_name) ... end)`
- `rfo.on_chat(function(player_name, text) ... end)`
- `rfo.on_admin_revive(function(player_id) ... end)` *(after the server sent `heal_fix`, `safe_respawn` or `respawn_here`; clients cannot trigger it)*
- `rfo.kv_get(key)` / `rfo.kv_set(key, value)` *(keys ignore letter case, like the MariaDB table behind them)*

## Client-Side Lua 5.4 API (`rfo.side == "client"`)
- **Core / Net (`rfo.*`)**:
  - `rfo.now_ms() -> integer`
  - `rfo.log(msg)`
  - `rfo.get_role() -> string`
  - `rfo.is_connected() -> boolean`
  - `rfo.leave_game()` *(ends the game)*
  - `rfo.emit_server(event, payload)`
  - `rfo.on_net(event, function(payload) ... end)`
  - `rfo.on_tick(function() ... end)` *(runs every frame on ViceHook script fiber)*
- **Overlay UI (`ui.*`)**:
  - `ui.draw_rect(x, y, w, h, 0xRRGGBBAA)`
  - `ui.draw_text(text, x, y, scale, 0xRRGGBBAA, align)`
  - `ui.notify(text)`
- **Input (`input.*`)**:
  - `input.is_focused() -> boolean`
  - `input.is_key_down(vk) -> boolean`
  - `input.block_key(vk)`
  - `input.open_game_menu() -> boolean` *(presses the game's own pause key; Esc cannot be blocked while it does)*
- **GTA VI Game Natives (`game.*`)**:
  - `game.state() -> { valid, x, y, z, heading, health, max_health, in_vehicle, aiming, dead }`
  - `game.catalog() -> { weapon_cats = {...}, vehicle_cats = {...} }`
  - `game.give_weapon(hash) -> boolean`
  - `game.spawn_vehicle(hash, warp_into) -> boolean`
  - `game.heal() -> boolean`
  - `game.unstuck_revive(x?, y?, z?) -> boolean`
  - `game.teleport(x, y, z) -> boolean`
  - `game.set_invincible(bool) -> boolean`
  - `game.clear_wanted() -> boolean`
  - `game.set_outfit(id) -> boolean` *(game outfit data id, not an `outfitSave` handle; synced to other players by `outfit_sync`; blocks for up to a few seconds)*

Hot-reload any server + client resource live without restarting the game by clicking **Reload Lua 5.4** in `txAdmin` (`http://YOUR_SERVER_IP:30121/admin`).
