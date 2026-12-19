--!strict
-- The tasks tab in the desktop app: the terminal layout plus a toolbar of buttons.

local common = require("./common")
local ui = require("./ui")

local function toolbar(model): any
    local r = model.focused
    local buttons: { any } = {
        { type = "button", label = "New task", effect = { state = { mode = "new_task", detail = false } } },
    }
    if r then
        table.insert(buttons, { type = "button", label = "Raise", effect = { action = "raise", rows = { r.id } } })
        table.insert(buttons, { type = "button", label = "Lower", effect = { action = "lower", rows = { r.id } } })
        table.insert(buttons, { type = "button", label = "Abandon", effect = { action = "abandon", rows = { r.id } } })
        local wt = ui.s(r.worktree)
        if wt ~= "" then
            table.insert(buttons, {
                type = "button",
                label = "Launch",
                effect = {
                    action = "launch",
                    rows = { r.id },
                    args = { terminal = "default" },
                    launch = { kind = "agent", path = wt, task = ui.s(r.slug), prompt = r.prompt },
                },
            })
            table.insert(buttons, { type = "button", label = "Terminal", effect = { launch = { kind = "terminal", path = wt } } })
            table.insert(buttons, { type = "button", label = "Editor", effect = { launch = { kind = "editor", path = wt } } })
        end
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
