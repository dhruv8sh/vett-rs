--!strict
-- The pull-requests tab in the desktop app: the terminal layout plus a toolbar.

local common = require("./common")
local ui = require("./ui")

local function toolbar(model, state): any
    local r = model.focused
    local items: { any } = {}
    if r then
        local function open(mode)
            return { state = ui.set(state, { mode = mode }) }
        end
        table.insert(items, { type = "link", text = common.ref(r), url = ui.s(r.url) })
        table.insert(items, { type = "button", label = "Review", effect = open("review") })
        table.insert(items, { type = "button", label = "Task", effect = { action = "task", rows = { r.id } } })
        table.insert(items, { type = "button", label = "Merge", effect = open("merge") })
        table.insert(items, { type = "button", label = if ui.s(r.stage) == "draft" then "Ready" else "Draft", effect = { action = "draft", rows = { r.id } } })
        table.insert(items, { type = "button", label = "Milestone", effect = open("milestone") })
        table.insert(items, { type = "button", label = "Labels", effect = open("labels") })
        table.insert(items, { type = "button", label = "New issue", effect = open("issue") })
    end
    return ui.toolbar(items)
end

return {
    init = function(_tab)
        return { detail = true, page = 1 }
    end,
    render = function(model, state)
        return ui.col({ toolbar(model, state), common.render(model, state, "gui") }, { ui.len(36), ui.fill() })
    end,
    keys = common.keys("gui"),
}
