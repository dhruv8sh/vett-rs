--!strict
-- The cargo tab in the desktop app: the terminal layout plus a toolbar of buttons.

local common = require("./common")
local ui = require("./ui")

local function toolbar(model): any
    local r = model.focused
    local buttons: { any } = {}
    if r then
        table.insert(buttons, { type = "button", label = "Edit manifest", effect = { launch = { kind = "editor", path = ui.s(r.path) } } })
        table.insert(buttons, { type = "button", label = "Terminal", effect = { launch = { kind = "terminal", path = common.dir(r) } } })
    end
    return ui.toolbar(buttons)
end

return {
    init = function(_tab)
        return { detail = true }
    end,
    render = function(model, state)
        return ui.col({ toolbar(model), common.render(model, state, "gui") }, { ui.len(36), ui.fill() })
    end,
    keys = common.keys("gui"),
}
