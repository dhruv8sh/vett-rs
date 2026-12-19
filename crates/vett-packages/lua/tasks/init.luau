--!strict
-- Tasks: the model is in `model.luau`, the views in `tui.luau` and `gui.luau`.

local model = require("./model")

return vett.package({
    name = "tasks",
    version = "1.0.0",
    description = "Tasks across registered projects: priorities, launches and pull requests",
    caps = { "store_read", "store_write", "vcs_read", "vcs_write", "forge_read", "forge_write", "fs_read", "agent" },
    tabs = model.tabs,
    commands = model.commands,
    views = {
        ["tasks.tui"] = require("./tui"),
        ["tasks.gui"] = require("./gui"),
    },
})
