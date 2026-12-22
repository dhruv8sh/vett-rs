--!strict
-- Dashboard: the model is in `model.luau`.

local model = require("./model")
local tui = require("./tui")
local ui = require("@ui")
local gui = require("./gui")

return vett.package({
    name = "dashboard",
    version = "1.0.0",
    description = "Registered projects with their work in flight",
    caps = { "store_read", "store_write", "forge_read" },
    tabs = model.tabs,
    views = ui.views({
        tab = "dashboard",
        tui = { render = tui.render, keys = tui.keys, on_result = tui.on_result, state = { page = 1 } },
        gui = { render = gui.render, keys = gui.keys, toolbar = gui.toolbar, on_result = gui.on_result, state = { page = 1 } },
        toolbar_in_body = true,
    }),
    commands = model.commands,
})
