--!strict
-- Milestones: the models are in `model.luau`, the views in `tui.luau` and `gui.luau`.

local model = require("./model")
local tui = require("./tui")
local gui = require("./gui")

return vett.package({
    name = "milestones",
    version = "1.0.0",
    description = "Milestones and their issues across registered repositories",
    caps = { "forge_read", "forge_write", "store_read", "store_write", "agent" },
    tabs = model.tabs,
    commands = model.commands,
    views = {
        ["milestones.tui"] = tui.milestones,
        ["milestones.gui"] = gui.milestones,
        ["milestone_items.tui"] = tui.items,
        ["milestone_items.gui"] = gui.items,
    },
})
