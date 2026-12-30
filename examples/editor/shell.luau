--!strict
-- A text editor: g.field on several lines, in a window. The lines fold at
-- the window's width or go on to the right, long files are fine (only the
-- lines in view are shaped), and a bar of its own shows where the text is.
--
--   genoma examples/editor                     its own source
--   EDIT=~/notes.txt genoma examples/editor    a file of yours
--
-- Ctrl+Return saves, Escape goes from the search back to the text. Return
-- in the search finds the next.
local g = require("@genoma")

local theme = {
    background = "#16181d",
    line = "#2a2e37",
    text = "#d8dee9",
    faint = "#7b8394",
    accent = "#88c0d0",
}

local path = g.env("EDIT") or (g.dir .. "/shell.luau")

local file = g.file { path = path }
local text = g.signal(file.text or "")
local saved = g.signal(text.value)
local wrap = g.signal(false)
local searching = g.signal(false)
local query = g.signal("")
local selection = g.signal(nil :: { number }?)
-- Where the caret is, told by the field.
local caret = g.signal({ from = 1, line = 1, column = 1 })
-- How far down the text is, how far it goes, and how tall the field is.
local scroll = g.signal({ y = 0, room = 0 })
local height = g.signal(1)

local function find()
    if query.value == "" then return end
    local from, to = string.find(text.value, query.value, caret.value.from + 1, true)
    if not from then
        from, to = string.find(text.value, query.value, 1, true)
    end
    if from and to then selection.value = { from, to } end
end

local function button(label: string, on: () -> boolean, press: () -> ())
    return g.capsule {
        role = "button",
        name = label,
        cursor = "pointer",
        padding_x = 10,
        height = 24,
        radius = 6,
        fill = function() return if on() then theme.accent else theme.line end,
        on_click = press,
        g.text { size = 12, color = function() return if on() then theme.background else theme.text end, text = label },
    }
end

return g.window {
    title = "Editor",
    app_id = "genoma-editor",
    width = 760,
    height = 560,

    g.capsule {
        direction = "column",
        align = "stretch",
        grow = 1,
        gap = 10,
        padding = 14,
        radius = 0,
        fill = theme.background,

        g.box {
            gap = 8,
            g.field {
                grow = 1,
                size = 13,
                color = theme.text,
                caret_color = theme.accent,
                placeholder = "Find",
                focused = function() return searching.value end,
                on_press = function() searching.value = true end,
                text = function() return query.value end,
                on_change = function(t: string) query.value = t end,
                on_submit = find,
                on_key = function(name: string)
                    if name == "Escape" then searching.value = false end
                end,
            },
            button("Fold lines", function() return wrap.value end, function() wrap.value = not wrap.value end),
        },

        g.box {
            grow = 1,
            align = "stretch",
            gap = 6,
            g.field {
                id = "page",
                multiline = true,
                tab = "    ",
                grow = 1,
                size = 14,
                font = "DejaVu Sans Mono",
                color = theme.text,
                caret_color = theme.accent,
                selection_color = "#88c0d055",
                placeholder = "Nothing written yet",
                wrap = function() return wrap.value end,
                focused = function() return not searching.value end,
                on_press = function() searching.value = false end,
                text = function() return text.value end,
                selection = function() return selection.value or { 1, 0 } end,
                on_change = function(t: string) text.value = t end,
                on_submit = function(t: string)
                    file:write(t)
                    saved.value = t
                end,
                on_caret = function(from: number, _to: number, line: number, column: number)
                    caret.value = { from = from, line = line, column = column }
                end,
                on_scroll = function(_x: number, y: number, _across: number, room: number)
                    scroll.value = { y = y, room = room }
                end,
                on_size = function(_: number, h: number) height.value = h end,
            },
            g.box {
                width = 4,
                align = "start",
                g.capsule {
                    present = function() return scroll.value.room > 0 end,
                    width = 4,
                    height = function()
                        return math.max(24, height.value * height.value / (height.value + scroll.value.room))
                    end,
                    offset_y = function()
                        local s, h = scroll.value, height.value
                        local own = math.max(24, h * h / (h + s.room))
                        return if s.room > 0 then (h - own) * s.y / s.room else 0
                    end,
                    fill = theme.line,
                },
            },
        },

        g.box {
            justify = "between",
            g.text { size = 12, color = theme.faint, text = string.match(path, "[^/]*$") or path },
            g.text {
                size = 12,
                color = theme.faint,
                text = function()
                    local c = caret.value
                    return `{if text.value == saved.value then "" else "Not saved   "}{c.line}:{c.column}`
                end,
            },
        },
    },
}
