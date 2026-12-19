--!strict
-- Milestones: the models are in `model.luau`.

local model = require("./model")

return vett.package({
    name = "milestones",
    version = "1.0.0",
    description = "Milestones and their issues across registered repositories",
    caps = { "forge_read", "forge_write", "store_read", "store_write", "agent" },
    tabs = model.tabs,
    commands = model.commands,
})
