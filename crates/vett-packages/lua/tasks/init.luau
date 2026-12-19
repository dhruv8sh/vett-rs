--!strict
-- Tasks: the model is in `model.luau`, the views from `@ui` over `common.luau`.

local model = require("./model")
local common = require("./common")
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
        render = common.render,
        keys = common.keys,
        toolbar = gui.toolbar,
        tui = { detail = false },
        gui = { detail = true },
    }),
})
