--!strict
-- Builds: the model is in `model.luau`.

local model = require("./model")
local common = require("./common")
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
        render = common.render,
        keys = common.keys,
        toolbar = gui.toolbar,
        tui = { detail = false },
        gui = { detail = true },
    }),
    commands = model.commands,
})
