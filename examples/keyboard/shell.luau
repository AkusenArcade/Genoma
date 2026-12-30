--!strict
-- A keyboard on the screen: it comes up when a field somewhere wants text
-- and goes when none does, and types into the window that has the keyboard,
-- which it never takes. Where no field says so (a game, an X11 program),
-- `genoma ipc keyboard toggle` brings it up. A held key repeats, Shift is
-- for the next letter, and the row on top shows what is around the caret.
--
--   genoma examples/keyboard
local g = require("@genoma")
local typing = require("@genoma/typing")
local kit = require("@genoma/kit")

local theme = kit.theme

local asked = g.signal(false)
local shift = g.signal(false)
local ctrl = g.signal(false)

typing:follow(true)

local function press(name: string, down: boolean)
    if #name == 1 and not ctrl.value then
        if down then
            typing:text(if shift.value then name:upper() else name)
            shift.value = false
        end
    else
        typing:key(name, { down = down, ctrl = ctrl.value })
        if not down then
            ctrl.value = false
        end
    end
end

local function key(label: string, width: number, on: () -> boolean, name: string?, act: (() -> ())?): any
    return g.capsule {
        role = "button", name = label, id = `key-{label}`, width = width, height = 52, radius = 12, align = "center", justify = "center",
        fill = function() return theme.get(if on() then "accent" else "control") end,
        on_press = function()
            if name then
                press(name, true)
            elseif act then
                act()
            end
        end,
        on_release = function()
            if name then
                press(name, false)
            end
        end,
        g.text { text = function() return if shift.value and #label == 1 then label:upper() else label end, size = 18, color = function() return theme.get("text") end },
    }
end

local function never(): boolean
    return false
end

local function letters(of: string, ...: any): any
    local row: any = { direction = "row", gap = 8 }
    for c in of:gmatch(".") do
        table.insert(row, key(c, 60, never, c))
    end
    for _, more in { ... } do
        table.insert(row, more)
    end
    return g.box(row)
end

-- What is around the caret; nothing of a password.
local function around(): string
    local w = typing.wanted
    if not w then
        return ""
    end
    return if w.secret then w.purpose else `{w.before:match("[^\n]*$")}|{w.after:match("^[^\n]*")}`
end

g.ipc("keyboard", {
    toggle = function()
        asked.value = not asked.value
    end,
})

return g.surface {
    name = "keyboard",
    layer = "overlay",
    anchor = "bottom",
    margin = { bottom = 16 },
    present = function() return asked.value or typing.wanted ~= nil end,
    g.capsule {
        direction = "column", align = "center", gap = 8, padding = 16, radius = 24,
        fill = function() return theme.get("background") end,
        g.text { text = around, size = 14, max_width = 640, ellipsize = "start", color = function() return theme.get("faint") end },
        letters("qwertyuiop"),
        letters("asdfghjkl", key("⏎", 60, never, "Return")),
        letters("zxcvbnm", key("⌫", 128, never, "BackSpace")),
        g.box {
            direction = "row", gap = 8,
            key("Shift", 90, function() return shift.value end, nil, function() shift.value = not shift.value end),
            key("Ctrl", 90, function() return ctrl.value end, nil, function() ctrl.value = not ctrl.value end),
            key("è", 60, never, nil, function() typing:text("è") end),
            key("Space", 220, never, "space"),
            key("👍", 60, never, nil, function() typing:text("👍") end),
            key("◀", 60, never, "Left"),
            key("▶", 60, never, "Right"),
        },
    },
}
