--!strict
-- Issue graph: the model is in `model.luau`, the views from `@ui` over `common.luau`.

local model = require("./model")
local common = require("./common")
local ui = require("@ui")

return vett.package({
    name = "graph",
    version = "1.0.0",
    description = "The issue dependency graph across registered repositories",
    caps = { "forge_read", "forge_write", "store_read", "store_write", "fs_write" },
    tabs = model.tabs,
    commands = model.commands,
    views = ui.views({
        tab = "graph",
        render = common.render,
        keys = common.keys,
        toolbar = common.toolbar,
        tui = { detail = false },
        gui = { detail = true },
    }),
})
