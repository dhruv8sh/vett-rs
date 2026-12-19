--!strict
-- The dashboard in the terminal.

local common = require("./common")

return {
    init = function(_tab)
        return { page = 1 }
    end,
    render = function(model, state)
        return common.render(model, state, "tui", nil)
    end,
    keys = common.keys("tui"),
    on_result = common.on_result,
}
