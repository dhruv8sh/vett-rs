--!strict
-- The builds tab in the desktop app: the terminal layout plus a toolbar.

local common = require("./common")
local ui = require("./ui")

local function toolbar(model, state): any
    local r = model.focused
    local items: { any } = {}
    if r then
        if common.active(r) then
            table.insert(items, { type = "button", label = "Cancel", effect = { state = ui.set(state, { mode = "cancel" }) } })
        end
        table.insert(items, { type = "button", label = "Run again", effect = { action = "rerun", rows = { r.id } } })
        if not common.is_local(r) and ui.s(r.state) == "succeeded" then
            table.insert(items, { type = "button", label = "Fetch files", effect = { state = ui.set(state, { mode = "fetch" }) } })
        end
        if common.is_local(r) and not ui.empty(r.cwd) then
            table.insert(items, { type = "button", label = "Terminal", effect = { launch = { kind = "terminal", path = ui.s(r.cwd) } } })
        end
        table.insert(items, { type = "button", label = "Copy command", effect = { copy = ui.s(r.command) } })
    end
    return ui.toolbar(items)
end

return {
    init = function(_tab)
        return { detail = true }
    end,
    render = function(model, state)
        return ui.col({ toolbar(model, state), common.render(model, state, "gui") }, { ui.len(36), ui.fill() })
    end,
    keys = common.keys("gui"),
}
