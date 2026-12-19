--!strict
-- The pull-requests tab in the terminal.

local common = require("./common")

return {
    init = function(_tab)
        return { detail = false, page = 1 }
    end,
    render = function(model, state)
        return common.render(model, state, "tui")
    end,
    keys = common.keys("tui"),
}
