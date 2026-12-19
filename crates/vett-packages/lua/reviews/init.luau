--!strict
-- Reviews: the models are in `model.luau`.

local model = require("./model")

return vett.package({
    name = "reviews",
    version = "1.0.0",
    description = "Review requests, review agents and their drafts",
    caps = { "forge_read", "forge_write", "store_read", "store_write", "agent" },
    tabs = model.tabs,
    commands = model.commands,
})
