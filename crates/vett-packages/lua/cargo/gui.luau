--!strict
-- The desktop toolbar of the cargo tab; the views are `ui.views` in `init.luau`.

local common = require("./common")
local ui = require("@ui")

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
    toolbar = toolbar,
}
