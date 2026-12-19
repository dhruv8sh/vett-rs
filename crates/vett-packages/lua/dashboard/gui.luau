--!strict
-- The desktop toolbar of the dashboard tab; the views are `ui.views` in `init.luau`.

local ui = require("@ui")

local function toolbar(model): any
    local r = model.focused
    local uri = if r then ui.uri(r.url) else nil
    return ui.toolbar({
        { type = "button", label = "New task", effect = { state = { mode = "new_task", page = 1 } } },
        { type = "button", label = "Add project", effect = { state = { mode = "add_project", page = 1 } } },
        if r and ui.s(r.root) ~= "" then { type = "button", label = "Terminal", effect = { launch = { kind = "terminal", path = ui.s(r.root) } } } else nil,
        if r and ui.s(r.root) ~= "" then { type = "button", label = "Editor", effect = { launch = { kind = "editor", path = ui.s(r.root) } } } else nil,
        if uri then { type = "link", text = "Repository", url = uri } else nil,
        { type = "button", label = "Sync tasks", effect = { action = "sync" } },
        { type = "button", label = "Refresh", effect = { refresh = true } },
    })
end

return {
    toolbar = toolbar,
}
