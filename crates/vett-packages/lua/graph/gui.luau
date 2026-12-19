--!strict
-- The issue graph in the desktop app: the terminal layout plus a toolbar.

local common = require("./common")
local ui = require("./ui")

return {
    init = function(_tab)
        return { detail = true }
    end,
    render = function(model, state)
        return ui.col({ common.toolbar(model), common.render(model, state, "gui") }, { ui.len(36), ui.fill() })
    end,
    keys = common.keys(),
}
