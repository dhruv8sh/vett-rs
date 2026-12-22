--!strict
-- Milestones: the models are in `model.luau`, the views from `@ui` over `tui.luau` and `gui.luau`.

local model = require("./model")
local tui = require("./tui")
local gui = require("./gui")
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
            tui = { render = tui.milestones, keys = tui.milestone_keys, state = { detail = true } },
            gui = { render = gui.milestones, keys = gui.milestone_keys, toolbar = gui.milestone_toolbar, state = { detail = true } },
        }),
        ui.views({
            tab = "milestone_items",
            tui = { render = tui.items, keys = tui.item_keys, state = { detail = false } },
            gui = { render = gui.items, keys = gui.item_keys, toolbar = gui.item_toolbar, state = { detail = true } },
        })
    ),
})
