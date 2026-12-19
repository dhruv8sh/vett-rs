--!strict
-- The dashboard in the desktop app: the terminal layout plus a toolbar.

local common = require("./common")
local ui = require("./ui")

local function toolbar(model, state): any
    local r = model.focused
    local items: { any } = {}
    if r then
        table.insert(items, { type = "button", label = "New task", effect = { state = ui.set(state, { mode = "new_task" }) } })
        if ui.s(r.root) ~= "" then
            table.insert(items, { type = "button", label = "Terminal", effect = { launch = { kind = "terminal", path = ui.s(r.root) } } })
            table.insert(items, { type = "button", label = "Editor", effect = { launch = { kind = "editor", path = ui.s(r.root) } } })
        end
        table.insert(items, { type = "button", label = "Remove", effect = { action = "remove", rows = { r.id } } })
        if not ui.empty(r.repo) then
            table.insert(items, { type = "link", text = ui.s(r.repo), url = "https://github.com/" .. ui.s(r.repo) })
        end
    end
    return ui.row(items)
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
