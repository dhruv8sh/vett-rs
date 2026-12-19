--!strict
-- Milestones: the models are in `model.luau`, the views from `@ui` over `common.luau`.

local model = require("./model")
local common = require("./common")
local ui = require("@ui")

return vett.package({
    name = "milestones",
    version = "1.0.0",
    description = "Milestones and their issues across registered repositories",
    caps = { "forge_read", "forge_write", "store_read", "store_write", "agent" },
    tabs = model.tabs,
    commands = model.commands,
    views = ui.all_views(
        ui.views({
            tab = "milestones",
            render = common.milestones,
            keys = common.milestone_keys,
            toolbar = common.milestone_toolbar,
            tui = { detail = true },
            gui = { detail = true },
        }),
        ui.views({
            tab = "milestone_items",
            render = common.items,
            keys = common.item_keys,
            toolbar = common.item_toolbar,
            tui = { detail = false },
            gui = { detail = true },
        })
    ),
})
