--!strict
-- The settings tab in the desktop app: the terminal layout plus a toolbar of buttons.

local common = require("./common")
local ui = require("./ui")

local function toolbar(model, state): any
    local scope = state.scope or "global"
    local buttons: { any } = {}
    for i, s in common.SECTIONS do
        table.insert(buttons, {
            type = "button",
            label = s[2],
            effect = { state = ui.set(state, { section = i }), query = common.query(i, scope) },
        })
    end
    local r = model.focused
    if r then
        table.insert(buttons, { type = "button", label = "Edit…", effect = ui.open(state, "edit", { value = ui.s(r.value) }) })
        table.insert(buttons, { type = "button", label = "Reset", effect = { action = "reset", rows = { r.id } } })
    end
    return ui.toolbar(buttons)
end

return {
    init = function(_tab)
        return { section = 0, scope = "global", detail = true }
    end,
    render = function(model, state)
        return ui.col({ toolbar(model, state), common.render(model, state, "gui") }, { ui.len(36), ui.fill() })
    end,
    keys = common.keys("gui"),
}
