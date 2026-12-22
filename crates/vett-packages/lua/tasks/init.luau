--!strict
-- Tasks: the model is in `model.luau`, the views from `@ui` over `tui.luau` and `gui.luau`.

local model = require("./model")
local tui = require("./tui")
local ui = require("@ui")
local gui = require("./gui")

return vett.package({
    name = "tasks",
    version = "1.0.0",
    description = "Tasks across registered projects: priorities, launches and pull requests",
    caps = { "store_read", "store_write", "vcs_read", "vcs_write", "forge_read", "forge_write", "fs_read", "agent" },
    tabs = model.tabs,
    commands = model.commands,
    views = ui.views({
        tab = "tasks",
        tui = { render = tui.render, keys = tui.keys, state = { detail = false } },
        gui = { render = gui.render, keys = gui.keys, toolbar = gui.toolbar, state = { detail = true } },
    }),
})
