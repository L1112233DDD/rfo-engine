-- resources/00_net/client/net.lua
-- CLIENT-SIDE ONLY. Loaded before every other resource.
--
-- Callbacks: a question to the server that always ends, with the answer or with the reason there is none.
--   rfo.callback(name, text, function(ok, value) ... end [, timeout_ms])   ok == false: value is "timeout", "unknown" or "error"
--   rfo.register_callback(name, function(text, reply) ... end)             for the server's questions: return the answer,
--                                                                          or keep `reply` and call it later, once
-- Events between resources of this side, in the order they were registered:
--   local h = rfo.on(name, fn)   rfo.off(h)   rfo.emit(name, ...) -> false when a handler called rfo.cancel_event()
-- A question asked until it is answered, for what a resource needs once:
--   rfo.ask_until(event, text, function() return answered end [, gap_ms [, tries]])
-- The FiveM names: RegisterNetEvent, TriggerServerEvent, AddEventHandler, RemoveEventHandler, TriggerEvent, CancelEvent.
-- An event carries one text. A function cannot travel: ask with a callback instead.
assert(rfo.side == "client", "00_net/client/net.lua must run on client")

local REQUEST, REPLY = "rfo:cb", "rfo:cb_r"
local TIMEOUT_MS = 8000
local ASK_GAP_MS, ASK_TRIES = 3000, 5

local pending, served, next_id = {}, {}, 0
local handlers, running = {}, nil
local asking = {}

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

local function finish(id, ok, value)
    local p = pending[id]
    if p then
        pending[id] = nil
        guarded("callback '" .. p.name .. "'", p.fn, ok, value)
    end
end

function rfo.callback(name, text, on_reply, timeout_ms)
    assert(type(name) == "string" and not name:find("\n", 1, true), "a callback's name is one line")
    assert(type(on_reply) == "function", "rfo.callback needs a function for the answer")
    next_id = next_id + 1
    local id = tostring(next_id)
    pending[id] = { fn = on_reply, name = name, due = rfo.now_ms() + (timeout_ms or TIMEOUT_MS) }
    rfo.emit_server(REQUEST, id .. "\n" .. name .. "\n" .. tostring(text or ""))
    return id
end

rfo.on_net(REPLY, function(text)
    local id, state, value = split3(text)
    if id then
        finish(id, state == "ok", value)
    end
end)

function rfo.register_callback(name, fn)
    assert(type(name) == "string" and type(fn) == "function", "rfo.register_callback(name, function)")
    served[name] = fn
end

rfo.on_net(REQUEST, function(text)
    local id, name, body = split3(text)
    if not id then
        return
    end
    local sent = false
    local function reply(value, failed)
        if not sent then
            sent = true
            rfo.emit_server(REPLY, id .. "\n" .. (failed and "err" or "ok") .. "\n" .. tostring(value == nil and "" or value))
        end
    end
    local fn = served[name]
    if not fn then
        return reply("unknown", true)
    end
    local ok, value = guarded("callback '" .. name .. "'", fn, body, reply)
    if not ok then
        reply("error", true)
    elseif value ~= nil then
        reply(value)
    end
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

function rfo.ask_until(event, text, answered, gap_ms, tries)
    local a = { event = event, text = text or "", answered = answered, gap = gap_ms or ASK_GAP_MS, left = tries or ASK_TRIES, at = nil }
    asking[#asking + 1] = a
    if rfo.is_connected() then
        a.at, a.left = rfo.now_ms(), a.left - 1
        rfo.emit_server(a.event, a.text)
    end
end

rfo.on_tick(function()
    local now = rfo.now_ms()
    local late = {}
    for id, p in pairs(pending) do
        if now >= p.due then
            late[#late + 1] = id
        end
    end
    for _, id in ipairs(late) do
        finish(id, false, "timeout")
    end
    for i = #asking, 1, -1 do
        local a = asking[i]
        local _, done = guarded("ask_until '" .. a.event .. "'", a.answered)
        if done or a.left <= 0 then
            table.remove(asking, i)
        elseif rfo.is_connected() and (not a.at or now - a.at >= a.gap) then
            a.at, a.left = now, a.left - 1
            rfo.emit_server(a.event, a.text)
        end
    end
end)

RegisterNetEvent = RegisterNetEvent or function(name, fn)
    if fn then
        rfo.on_net(name, fn)
    end
end
TriggerServerEvent = TriggerServerEvent or function(name, text)
    rfo.emit_server(name, tostring(text or ""))
end
AddEventHandler = AddEventHandler or rfo.on
RemoveEventHandler = RemoveEventHandler or rfo.off
TriggerEvent = TriggerEvent or rfo.emit
CancelEvent = CancelEvent or rfo.cancel_event
