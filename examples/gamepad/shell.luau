--!strict
-- A shelf walked with a controller: the cross or the left stick go to the
-- nearest tile on that side, the south button opens it, the east one lets
-- the focus go. The keyboard does the same. Above, what the controller says.
--
--   genoma examples/gamepad
local g = require("@genoma")
local gamepad = require("@genoma/gamepad")
local kit = require("@genoma/kit")

local theme = kit.theme

local opened = g.signal(0)
local last = g.signal("")

gamepad:on_button(function(button, down)
    last.value = if down then button else ""
    print(`{button} {if down then "down" else "up"}`)
end)

local function text(of: string | () -> string, size: number): any
    return g.text { text = of, size = size, color = function() return theme.get("text") end }
end

local function who(): string
    for _, pad in gamepad.pads do
        if pad.id == gamepad.used then
            return `{pad.name} ({pad.kind})`
        end
    end
    return "No controller"
end

-- Where a stick is: a dot in its ring.
local function stick(x: () -> number, y: () -> number): any
    local colour = function() return theme.get("text") end
    return g.capsule {
        width = 56, height = 56, radius = 28, outline = colour, align = "center", justify = "center",
        g.capsule {
            width = 10, height = 10, radius = 5, fill = colour,
            offset_x = function() return x() * 22 end,
            offset_y = function() return y() * 22 end,
        },
    }
end

local function tile(n: number): any
    return g.capsule {
        role = "button", name = tostring(n), width = 150, height = 96, radius = 14, align = "center", justify = "center",
        fill = function() return theme.get(if opened.value == n then "accent" else "control") end,
        on_click = function()
            opened.value = n
            print(`opened {n}`)
        end,
        text(tostring(n), 22),
    }
end

local rows = {}
for r = 0, 2 do
    -- The last row has fewer: down from the fourth tile finds the nearest.
    local row: any = { direction = "row", gap = 14 }
    for c = 1, if r == 2 then 2 else 4 do
        table.insert(row, tile(r * 4 + c))
    end
    table.insert(rows, g.box(row))
end

return g.window {
    title = "Gamepad",
    app_id = "genoma.example.gamepad",
    width = 720,
    height = 500,
    g.capsule {
        grow = 1, direction = "column", align = "start", gap = 18, padding = 24, radius = 0,
        fill = function() return theme.get("background") end,
        navigate = true,
        navigate_by = "place",
        focus_color = function() return theme.get("accent") end,
        g.box {
            direction = "row", align = "center", gap = 18,
            stick(function() return gamepad:axes().left_x end, function() return gamepad:axes().left_y end),
            stick(function() return gamepad:axes().right_x end, function() return gamepad:axes().right_y end),
            g.box { direction = "column", gap = 4, text(who, 15), text(function() return last.value end, 13) },
        },
        table.unpack(rows),
    },
}
