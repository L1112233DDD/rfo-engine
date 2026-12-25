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
ui_page = "ui/index.html"   # optional, see "HTML pages"
files = ["ui/**"]           # what the page loads: one file, "dir/*" or, with subfolders, "dir/**"
```

## Shared UI kit (`00_ui_kit`)
All client scripts share one Lua state and load in folder-name order. `00_ui_kit` loads first and defines `rfo_ui`.
Draw every menu with it, and all of them look and move alike: one palette (`c`), one slant for every cut corner, one speed.
On a bridge before 0.3.0 the same calls draw plain boxes that do not move.

```lua
local T = rfo_ui
rfo.on_tick(function()
    if not open then return end               -- it fades away by itself
    T.use_mouse()
    T.begin("shop", "right")                  -- slides in from the right, all of it as one thing
    local top = T.frame("shop", 0.70, 0.10, 0.28, 0.60, "المتجر", "رصيدك 500")
    T.turn("shop/page", page, page, 0.70, top, 0.28, 0.44)   -- another page pushes the old one aside
    T.rows("shop/rows", 0.70, top, 0.28, T.row_h, #goods, sel)
    T.turned()
    T.finish()
end)
```

- **Parts**: `frame`, `foot`, `tabs`, `rows`, `list`, `section`, `button`, `tag`, `switch`, `stepper`, `meter`, `page`, `hints`, `toast`.
- **Shapes and text**: `slant`, `plate`, `outline`, `poly`, `line`, `glow`, `dim`, `icon`; `text` and `label` for Arabic and mixed
  text (not `ui.draw_text`), `fit` for a text that may be too long.
- **Movement**: `begin`/`finish`, `turn`/`turned`, `ease(id, target)`. Every `begin` needs its `finish` in the same frame.
- **The loading screen**: while the launcher's loading screen is over the game, nothing that scripts draw is shown, no key or mouse
  reaches them, and toasts wait. `visible()` says whether it is gone; start timers and sounds of a menu from then on.
- **Mouse**: call `use_mouse()` every frame a menu is open, then `touch`, `touch_rows`, `drag`, `wheel`, `mouse_back`.
- **Keys the player can change**: `bind(id, label, vk)` once, then `key(id)` every time; `key_binds` shows and saves them.
- `page_open` holds the name of the full page that is open; `typing` is true while letters are being written.

## The same for everybody at once (`01_live`)
What one player's menu shows about another comes from one table on the server. A change goes to everyone in the moment it happens,
and a menu that reads the table while it draws changes by itself; none has to be closed and opened again.

- Server: `_rfo_tell(player_id, key, value)`, or `"*"` instead of the id for the server itself; no value takes it away. What belongs
  to a player goes when they leave.
- Client: `rfo_ui.live(player_id, key)` in every frame, `rfo_ui.on_live(function(id, key, value) ... end)` for what is done once.
- There already: `mode` (`story`, `pvp`), `area`, `char`, `state` (`down`), and for `"*"` `pvp` and `leader`.

## Callbacks and events (`00_net`)

Loaded before every other resource, on both sides. An event carries one text; a function cannot travel, so a question that needs an answer is a callback: it always ends, with the answer or with the reason there is none.

| Side | Call | Meaning |
|---|---|---|
| client | `rfo.callback(name, text, function(ok, value) end [, timeout_ms])` | asks the server; `ok == false`: `value` is `timeout`, `unknown` or `error` |
| server | `rfo.register_callback(name, function(player_id, player_name, text, reply) end)` | return the answer, or keep `reply` and call it later, once |
| server | `rfo.callback(player_id, name, text, function(ok, value) end [, timeout_ms])` | asks one player; also fails with `left`; only that player's answer counts |
| client | `rfo.register_callback(name, function(text, reply) end)` | answers the server |
| client | `rfo.ask_until(event, text, function() return answered end [, gap_ms [, tries]])` | sends a plain event again until its answer came (3 s apart, 5 times) |
| both | `rfo.on(name, fn)` -> handle, `rfo.off(handle)`, `rfo.emit(name, ...)`, `rfo.cancel_event()` | events between resources of one side, in registration order; one failing handler does not stop the next; `emit` returns `false` when cancelled |

The default timeout is 8 s. The FiveM names exist too: `RegisterNetEvent`, `TriggerServerEvent`, `TriggerClientEvent` (`-1`: everyone), `AddEventHandler`, `RemoveEventHandler`, `TriggerEvent`, `CancelEvent`. A server net handler gets `(player_id, player_name, text)`; there is no global `source`.

Limits: a client's event text over 32 KiB is refused and logged (not shortened); 45 events a second per player, more are dropped; a server event text over 200 KiB is not sent. `rfo:cb` and `rfo:cb_r` are taken. Events of `emit_client` and `emit_all_clients` reach a player in the order the script sent them.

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
- `rfo.on_admin_revive(function(player_id, kind) ... end)` *(after the server sent `heal_fix`, `safe_respawn` or `respawn_here`; clients cannot trigger it)*
- `rfo.kv_get(key)` / `rfo.kv_set(key, value)` *(keys ignore letter case, like the MariaDB table behind them)*

## Client-Side Lua 5.4 API (`rfo.side == "client"`)
- **Core / Net (`rfo.*`)**:
  - `rfo.now_ms() -> integer`
  - `rfo.log(msg)`
  - `rfo.get_role() -> string`
  - `rfo.is_connected() -> boolean`
  - `rfo.leave_game()` *(ends the game)*
  - `rfo.servers() -> { { name, addr, current }, ... }` *(from 0.3.0: the servers saved in the player's launcher; empty when an older launcher started the game)*
  - `rfo.switch_server(addr) -> boolean` *(from 0.3.0: ends the game, and the launcher starts it again on that server. Only another address from `rfo.servers()` is accepted; ask the player first)*
  - `rfo.emit_server(event, payload)`
  - `rfo.on_net(event, function(payload) ... end)`
  - `rfo.on_tick(function() ... end)` *(runs every frame on ViceHook script fiber)*
  - the event `rfo:notice` *(from 0.3.0: a line the bridge has for the player, such as a vehicle that could not be spawned. `00_ui_kit` shows it as a toast; when no script listens the bridge uses ViceHook's own message)*
- **Overlay UI (`ui.*`)**:
  - `ui.draw_rect(x, y, w, h, 0xRRGGBBAA)`
  - `ui.draw_text(text, x, y, scale, 0xRRGGBBAA, align)`
  - `ui.notify(text)` *(the same as a toast of `00_ui_kit`)*
  - `ui.draw_blur(x, y, w, h, amount, 0xRRGGBBAA)`
  - All of these are absent in bridges before 0.3.0; `00_ui_kit` uses them where they are there:
    - `ui.draw_gradient(x, y, w, h, from, to, across, radius)` *(rounded corners; a plain box in an older ViceHook)*
    - `ui.draw_poly({ x, y, ... }, 0xRRGGBBAA)` *(3 to 64 points around the shape, without dents)*, `ui.draw_fade({ x, y, ... }, { 0xRRGGBBAA, ... })` *(up to 32 points, up to 8 colours from left to right)*, `ui.draw_line(x1, y1, x2, y2, width, 0xRRGGBBAA)`
    - `ui.clip(x, y, w, h)`, `ui.unclip()`
    - `ui.font(family, weight) -> font | nil` *(`nil` when Windows lacks it)*, `ui.text_width(text, size, font) -> number`, `ui.draw_text(..., align, font)`
    - `ui.enter(name, dx, dy, page, way)`, `ui.leave()` *(what is drawn in between is one group: it comes in from `dx, dy`, fades away when it is not drawn any more, and one page pushes the other aside when `page` changes)*
    - `ui.visible() -> boolean` *(false while the loading screen is up, and while the game still loads after a player closed it)*, `ui.aspect() -> number` *(the window's width by its height)*
- **Input (`input.*`)**:
  - `input.is_focused() -> boolean`
  - `input.is_key_down(vk) -> boolean`
  - `input.block_key(vk)`
  - `input.key_text(vk) -> string` *(what the key writes in the player's keyboard language)*
  - `input.mouse() -> x, y, buttons, wheel` / `input.take_mouse()`
  - `input.open_game_menu() -> boolean` *(presses the game's own pause key; Esc cannot be blocked while it does)*
- **GTA VI Game Natives (`game.*`)**:
  - `game.state() -> { valid, x, y, z, heading, health, max_health, in_vehicle, aiming, dead, on_mission }` *(`on_mission`, from 0.3.0: a mission of the story runs)*
  - `game.catalog() -> { weapon_cats = {...}, vehicle_cats = {...} }`
  - `game.give_weapon(hash) -> boolean`
  - `game.spawn_vehicle(hash, warp_into) -> boolean` *(from 0.3.0: of more than 20 brought like this, the oldest that are empty and further than 260 m away go back to the game)*
  - `game.heal() -> boolean`
  - `game.unstuck_revive(x?, y?, z?) -> boolean`
  - `game.teleport(x, y, z) -> boolean`
  - `game.set_invincible(bool) -> boolean`
  - `game.clear_wanted() -> boolean`
  - `game.empty_world(bool)` *(from 0.3.0: only the players are there: no NPCs, animals, police or vehicles, none of their sounds, and no new ones. What the story holds on to is hidden and cannot hurt the player, and none of its side events begins. The story is not saved meanwhile, neither by itself nor by hand. `false` gives everything back the way it was. Players that `game.set_pvp_peers` leaves out are not shown meanwhile, and `game.spawn_vehicle` does nothing)*
  - `game.share_street_cars(bool)` *(from 0.3.0: the parked cars around the players are the same ones for everybody, and one that is pushed moves for all; none are exchanged while a mission of the story runs or the player drives fast. Moving traffic stays each game's own)*
  - `game.set_loadout({ { hash = 0x298D4E30, rounds = 30 }, ... }) -> boolean` *(from 0.3.0: lends these weapons, the first one goes in the hand, no `rounds` means as many as fit; no other weapon stays in the hand until `game.set_loadout()` takes them back, and the story is not saved before that. What the player owned, rounds included, is as before. `false`: this game cannot lend weapons)*
  - `game.loadout_refused() -> { hash, ... }` *(from 0.3.0: weapons of the loadout the game would not give, since the last call)*
  - `game.loadout_bag() -> hash | nil`, `game.swap_weapon()` *(from 0.3.0: two long guns fit on the body, a third one of the loadout waits in the bag; `swap_weapon` trades it for the long gun the player holds or held last)*
  - `game.dodge() -> bool` *(from 0.3.0: throws the player the way they are moving, or straight ahead when they stand; false when they cannot, as in a vehicle or in water)*
  - `game.set_fence(west, south, east, north) -> boolean` *(from 0.3.0: the player, or the car they drive, cannot cross the line; no arguments: no fence)*
  - `game.on_screen({ x, y, z, x, y, z, ... }) -> { { x, y } | false, ... }` *(from 0.3.0: where places in the world are on the screen)*
  - `game.worn_look() -> string | nil` *(from 0.3.0: what the character has on, a second or two old)*, `game.wardrobe_put_on(look) -> true | false | nil` *(puts it back on. Of everybody but Jason and Lucia the game makes another person each time; the look then brings face and hair too. `true`: the character wears all of it. `false`: not yet, because it is waiting, still loading or there is no body; ask again, every 300 ms for example. `nil`: the game does not load it, so stop asking. `char_select/client/design.lua` then tells the player and leaves the saved look as it is)*
  - `game.wardrobe_open()`, `wardrobe_slots() -> { { id, styles, style, colors, color, removable }, ... } | nil, why`, `wardrobe_wear(id, style, color)`, `wardrobe_undo()`, `wardrobe_look() -> string | nil`, `wardrobe_close()` *(from 0.3.0: what a page like `char_select/client/design.lua` needs. `nil` without a reason: still reading)*
  - `game.set_outfit(id) -> boolean` *(game outfit data id, not an `outfitSave` handle; synced to other players by `outfit_sync`; blocks for up to a few seconds)*
- **Voice (`mic.*`)**, absent in bridges before 0.3.0:
  - `mic.talk()` *(repeat every frame while the player talks)*, `mic.test()` *(measures only, sends nothing)*
  - `mic.set(always_open, near_only, volume)`, `mic.mute(player_id, bool)` *(both are back to normal when the scripts reload)*
  - `mic.own() -> level, is_sending`, `mic.speaking() -> { { id, level } }`
  - `mic.trouble() -> "" | "off" | "no_udp" | "blocked" | "no_device"`
- **The phone in the character's hand (`phone.*`)**, absent in bridges before 0.3.0:
  - `phone.ready()`, `phone.is_open()`, `phone.close()` *(presses the game's "back")*, `phone.badges()`
  - `phone.draw(function() ... end)` *(drawing calls inside go to the phone's 512 x 1024 screen, 0 to 1 across and down)*
  - `phone.hide()` *(the game's own screen again; not inside `phone.draw`, which ends by showing what was drawn)*

## HTML pages (`nui.*`), absent in bridges before 0.3.0
A resource with a `ui_page` gets one page over the whole game window, as in FiveM. Every function belongs to the resource
whose code is running, also inside ticks, events and functions another resource calls, and returns `false` when that
resource has no page or the browser is missing.

- `nui.ready() -> boolean` *(ask when opening a menu, not once at load: the browser takes a second or two to start)*
- `nui.send(value) -> boolean` *(`SendNUIMessage`; the page gets it as `event.data` of a `message` event)*
- `nui.show(bool) -> boolean` *(a page starts hidden; one that never takes the keyboard, like a HUD, needs this)*
- `nui.focus(keyboard, cursor) -> boolean` *(`SetNuiFocus`; `true` also shows the page)*
- `nui.on(name, function(data, reply) ... end)` *(`RegisterNUICallback`; the page asks with `fetch('https://<resource>/<name>', { method: 'POST', body })`)*
- `nui.on_close(function() ... end)` *(the page was closed for the player: Esc, or it crashed)*

```lua
local function open()
    if not (nui and nui.ready()) then return open_lua_menu() end
    nui.send({ action = "open", cash = money.get_cash() })
    nui.focus(true, true)
end
nui.on("close", function(_, reply) nui.focus(false, false) nui.show(false) reply("ok") end)
```

- While a page has the focus, keyboard and mouse are the page's: `input.is_key_down` is `false` for every key and the game
  gets none. With `(false, true)` too, since the game window cannot keep the keyboard under a page that takes clicks.
- **Esc always ends a page.** It has a second to close itself; then it is hidden and `nui.on_close` runs. Use another key,
  such as Backspace, to go back inside a page.
- `reply` may be called later. A page that gets no answer sees status 504 after 10 seconds, 404 for a name without
  `nui.on`, 400 for a body that is not JSON and 500 when the script failed. More than 64 open requests get 429.
- Messages, requests and answers: 256 KiB each. Scripts and pages of all resources together: 480 KiB, images count a third
  more; the server leaves out the last pages above that and says so in its log. Bigger pictures can come from an `https:` address.
- Pages cannot reach the player's own computer or home network. A resource with a page uses only `a-z 0-9 _ -` in its name.

PvP areas live in `char_select/server/main.lua` (`ZONES`). Other server scripts read a player's area with `_rfo_zone_of(id)` and
call `_rfo_zone_moved(id, x, y, z)` before moving a PvP player on purpose: their game stops them at the edge of the area it knows.

Events the server answers itself: `phone:news` and `phone:send` (`name\ntext`, empty name for everyone) use the launcher's messages. It
sends every game `launcher:everyone` when there is a new message for all.

Without a server there are no scripts either: the bridge then shows its own page (`bridge/src/link.lua`, drawn with `00_ui_kit`) with the
reason, the next try and the way out. It goes when the server's scripts arrive.

Hot-reload any server + client resource live without restarting the game by clicking **Reload Lua 5.4** in `txAdmin` (`http://YOUR_SERVER_IP:30121/admin`).
