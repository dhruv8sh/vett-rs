--!strict
-- The milestones and milestone items tabs in the terminal.

local common = require("./common")

return {
    milestones = {
        init = function(_tab)
            return { detail = true }
        end,
        render = function(model, state)
            return common.milestones(model, state, "tui")
        end,
        keys = common.milestone_keys(),
    },
    items = {
        init = function(_tab)
            return { detail = false }
        end,
        render = function(model, state)
            return common.items(model, state, "tui")
        end,
        keys = common.item_keys(),
    },
}
