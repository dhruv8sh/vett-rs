--!strict
-- The settings tab in the terminal.

local common = require("./common")

return {
    init = function(_tab)
        return { section = 0, scope = "global" }
    end,
    render = function(model, state)
        return common.render(model, state, "tui")
    end,
    keys = common.keys("tui"),
}
