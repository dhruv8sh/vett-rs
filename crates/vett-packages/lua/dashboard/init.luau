--!strict
-- Dashboard: the model is in `model.luau`.

local model = require("./model")

return vett.package({
    name = "dashboard",
    version = "1.0.0",
    description = "Registered projects with their work in flight",
    caps = { "store_read", "store_write", "forge_read" },
    tabs = model.tabs,
    views = {
        ["dashboard.tui"] = require("./tui"),
        ["dashboard.gui"] = require("./gui"),
    },
    commands = model.commands,
})
