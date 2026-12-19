--!strict
-- Boards: the model is in `model.luau`, the views in `tui.luau` and `gui.luau`.

local model = require("./model")

return vett.package({
    name = "boards",
    version = "1.0.0",
    description = "Items of the GitHub Projects boards linked to registered repositories",
    caps = { "forge_read", "forge_write", "store_read", "store_write" },
    tabs = model.tabs,
    views = {
        ["boards.tui"] = require("./tui"),
        ["boards.gui"] = require("./gui"),
    },
})
