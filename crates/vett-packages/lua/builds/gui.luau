--!strict
-- The desktop toolbar of the builds tab; the views are `ui.views` in `init.luau`.

local common = require("./common")
local ui = require("@ui")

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
    toolbar = toolbar,
}
