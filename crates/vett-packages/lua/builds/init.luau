--!strict
-- Builds: the model is in `model.luau`.

local model = require("./model")

return vett.package({
    name = "builds",
    version = "1.0.0",
    description = "The build queue and recent builds",
    caps = { "store_read", "build", "fs_write" },
    tabs = model.tabs,
    views = {
        ["builds.tui"] = require("./tui"),
        ["builds.gui"] = require("./gui"),
    },
    commands = model.commands,
})
