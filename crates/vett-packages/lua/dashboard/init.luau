--!strict
-- Dashboard: the model is in `model.luau`.

local model = require("./model")
local common = require("./common")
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
        render = common.render,
        keys = common.keys,
        toolbar = gui.toolbar,
        tui = { page = 1 },
        gui = { page = 1 },
        toolbar_in_body = true,
        on_result = common.on_result,
    }),
    commands = model.commands,
})
