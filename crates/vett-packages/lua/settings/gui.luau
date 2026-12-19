--!strict
-- The desktop toolbar of the settings tab; the views are `ui.views` in `init.luau`.

local common = require("./common")
local ui = require("@ui")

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
    toolbar = toolbar,
}
