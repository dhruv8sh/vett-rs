--!strict
-- Boards: the model is in `model.luau`, the views from `@ui` over `common.luau`.

local model = require("./model")
local common = require("./common")
local ui = require("@ui")

return vett.package({
    name = "boards",
    version = "1.0.0",
    description = "Items of the GitHub Projects boards linked to registered repositories",
    caps = { "forge_read", "forge_write", "store_read", "store_write" },
    tabs = model.tabs,
    views = ui.views({
        tab = "boards",
        render = common.render,
        keys = common.keys,
        toolbar = common.toolbar,
        tui = { detail = false },
        gui = { detail = true },
    }),
})
