--!strict
-- Builds: the model is in `model.luau`.

local model = require("./model")
local tui = require("./tui")
local ui = require("@ui")
local gui = require("./gui")

return vett.package({
    name = "builds",
    version = "1.0.0",
    description = "The build queue and recent builds",
    caps = { "store_read", "build", "fs_write" },
    tabs = model.tabs,
    views = ui.views({
        tab = "builds",
        tui = { render = tui.render, keys = tui.keys, state = { detail = false } },
        gui = { render = gui.render, keys = gui.keys, state = { detail = true } },
    }),
    commands = model.commands,
})
