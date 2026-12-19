--!strict
-- Issue graph: the model is in `model.luau`, the views in `tui.luau` and `gui.luau`.

local model = require("./model")

return vett.package({
    name = "graph",
    version = "1.0.0",
    description = "The issue dependency graph across registered repositories",
    caps = { "forge_read", "forge_write", "store_read", "store_write", "fs_write" },
    tabs = model.tabs,
    commands = model.commands,
    views = {
        ["graph.tui"] = require("./tui"),
        ["graph.gui"] = require("./gui"),
    },
})
