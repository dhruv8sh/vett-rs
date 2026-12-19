--!strict
-- Pull requests: the model is in `model.luau`.

local model = require("./model")

return vett.package({
    name = "prs",
    version = "1.0.0",
    description = "Your open pull requests across registered projects",
    caps = { "forge_read", "forge_write", "store_read", "store_write", "agent" },
    tabs = model.tabs,
    views = {
        ["prs.tui"] = require("./tui"),
        ["prs.gui"] = require("./gui"),
    },
})
