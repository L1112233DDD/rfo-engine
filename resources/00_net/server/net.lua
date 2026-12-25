-- resources/00_net/server/net.lua
-- SERVER-SIDE ONLY. Loaded before every other resource.
--
-- Callbacks: a question that always ends, with the answer or with the reason there is none.
--   rfo.register_callback(name, function(player_id, player_name, text, reply) ... end)
--       return the answer, or keep `reply` and call it later, once; an error answers the player "error"
--   rfo.callback(player_id, name, text, function(ok, value) ... end [, timeout_ms])
--       ok == false: value is "timeout", "unknown", "error" or "left"; only that player's answer counts
-- Events between resources of this side, in the order they were registered:
--   local h = rfo.on(name, fn)   rfo.off(h)   rfo.emit(name, ...) -> false when a handler called rfo.cancel_event()
-- The FiveM names: RegisterNetEvent, RegisterServerEvent, TriggerClientEvent (-1: everyone), AddEventHandler,
-- RemoveEventHandler, TriggerEvent, CancelEvent. A net handler gets (player_id, player_name, text): there is no global `source`.
-- An event carries one text. A function cannot travel: ask with a callback instead.
assert(rfo.side == "server", "00_net/server/net.lua must run on server")

local REQUEST, REPLY = "rfo:cb", "rfo:cb_r"
local TIMEOUT_MS = 8000

local pending, served, next_id = {}, {}, 0
local handlers, running = {}, nil

local function split3(text)
    local a = text:find("\n", 1, true)
    local b = a and text:find("\n", a + 1, true)
    if not b then
        return nil
    end
    return text:sub(1, a - 1), text:sub(a + 1, b - 1), text:sub(b + 1)
end

local function guarded(what, fn, ...)
    local ok, err = pcall(fn, ...)
    if not ok then
        rfo.log("[net] " .. what .. ": " .. tostring(err))
    end
    return ok, err
end

local function finish(key, ok, value)
    local p = pending[key]
    if p then
        pending[key] = nil
        guarded("callback '" .. p.name .. "'", p.fn, ok, value)
    end
end

local function finish_all(pick, value)
    local keys = {}
    for key, p in pairs(pending) do
        if pick(p) then
            keys[#keys + 1] = key
        end
    end
    for _, key in ipairs(keys) do
        finish(key, false, value)
    end
end

function rfo.register_callback(name, fn)
    assert(type(name) == "string" and type(fn) == "function", "rfo.register_callback(name, function)")
    served[name] = fn
end

rfo.on_net(REQUEST, function(player_id, player_name, text)
    local id, name, body = split3(text)
    if not id or #id > 16 then
        return
    end
    local sent = false
    local function reply(value, failed)
        if not sent then
            sent = true
            rfo.emit_client(player_id, REPLY, id .. "\n" .. (failed and "err" or "ok") .. "\n" .. tostring(value == nil and "" or value))
        end
    end
    local fn = served[name]
    if not fn then
        return reply("unknown", true)
    end
    local ok, value = guarded("callback '" .. name .. "' for " .. tostring(player_name), fn, player_id, player_name, body, reply)
    if not ok then
        reply("error", true)
    elseif value ~= nil then
        reply(value)
    end
end)

function rfo.callback(player_id, name, text, on_reply, timeout_ms)
    assert(type(name) == "string" and not name:find("\n", 1, true), "a callback's name is one line")
    assert(type(on_reply) == "function", "rfo.callback needs a function for the answer")
    next_id = next_id + 1
    local id = tostring(next_id)
    pending[player_id .. ":" .. id] = { fn = on_reply, name = name, player = player_id, due = rfo.now_ms() + (timeout_ms or TIMEOUT_MS) }
    rfo.emit_client(player_id, REQUEST, id .. "\n" .. name .. "\n" .. tostring(text or ""))
    return id
end

rfo.on_net(REPLY, function(player_id, _, text)
    local id, state, value = split3(text)
    if id then
        finish(player_id .. ":" .. id, state == "ok", value)
    end
end)

rfo.on_leave(function(player_id)
    finish_all(function(p) return p.player == player_id end, "left")
end)

rfo.on_tick(function()
    local now = rfo.now_ms()
    finish_all(function(p) return now >= p.due end, "timeout")
end)

function rfo.on(name, fn)
    assert(type(name) == "string" and type(fn) == "function", "rfo.on(name, function)")
    local list = handlers[name] or {}
    handlers[name] = list
    list[#list + 1] = fn
    return { name = name, fn = fn }
end

function rfo.off(handle)
    local list = handle and handlers[handle.name]
    for i = #(list or {}), 1, -1 do
        if list[i] == handle.fn then
            table.remove(list, i)
            return true
        end
    end
    return false
end

function rfo.emit(name, ...)
    local list = handlers[name]
    if not list then
        return true
    end
    local event, outer = { canceled = false }, running
    running = event
    for _, fn in ipairs({ table.unpack(list) }) do
        guarded("event '" .. name .. "'", fn, ...)
    end
    running = outer
    return not event.canceled
end

function rfo.cancel_event()
    if running then
        running.canceled = true
    end
end

RegisterNetEvent = RegisterNetEvent or function(name, fn)
    if fn then
        rfo.on_net(name, fn)
    end
end
RegisterServerEvent = RegisterServerEvent or RegisterNetEvent
TriggerClientEvent = TriggerClientEvent or function(name, target, text)
    if target == -1 or target == "-1" then
        rfo.emit_all_clients(name, tostring(text or ""))
    else
        rfo.emit_client(tostring(target), name, tostring(text or ""))
    end
end
AddEventHandler = AddEventHandler or rfo.on
RemoveEventHandler = RemoveEventHandler or rfo.off
TriggerEvent = TriggerEvent or rfo.emit
CancelEvent = CancelEvent or rfo.cancel_event
