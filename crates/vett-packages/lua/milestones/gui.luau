--!strict
-- The milestones and milestone items tabs in the desktop app: the terminal layout plus a
-- toolbar of buttons and links.

local common = require("./common")
local ui = require("./ui")

return {
    milestones = {
        init = function(_tab)
            return { detail = true }
        end,
        render = function(model, state)
            return ui.col({ common.milestone_toolbar(model), common.milestones(model, state, "gui") }, { ui.len(36), ui.fill() })
        end,
        keys = common.milestone_keys(),
    },
    items = {
        init = function(_tab)
            return { detail = true }
        end,
        render = function(model, state)
            return ui.col({ common.item_toolbar(model), common.items(model, state, "gui") }, { ui.len(36), ui.fill() })
        end,
        keys = common.item_keys(),
    },
}
