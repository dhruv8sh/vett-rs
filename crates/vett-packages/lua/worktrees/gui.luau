--!strict
-- The worktrees tab in the desktop app: the terminal layout plus a toolbar of buttons.

local common = require("./common")
local ui = require("./ui")

local function toolbar(model, state): any
    local r = model.focused
    local buttons: { any } = {
        { type = "button", label = "Idle only", effect = { query = if model.query == "is:idle" then "" else "is:idle" } },
        { type = "button", label = "Prune idle…", effect = ui.open(state, "prune", { delete_branch = false }) },
        { type = "button", label = "Remove suggested…", effect = ui.open(state, "prune_suggested", { delete_branch = false }) },
    }
    if r and not ui.v(r.missing) then
        local path = ui.s(r.path)
        table.insert(buttons, { type = "button", label = "Terminal", effect = { launch = { kind = "terminal", path = path } } })
        table.insert(buttons, { type = "button", label = "Editor", effect = { launch = { kind = "editor", path = path } } })
        table.insert(buttons, { type = "button", label = "Launch agent", effect = { launch = { kind = "agent", path = path } } })
    end
    if r then
        table.insert(buttons, { type = "button", label = "Remove…", effect = ui.open(state, "remove", { delete_branch = false, force = false }) })
    end
    return ui.toolbar(buttons)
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
