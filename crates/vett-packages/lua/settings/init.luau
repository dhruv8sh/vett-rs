--!strict
-- Settings: the model is in `model.luau`, the views from `@ui` over `tui.luau` and `gui.luau`.

local model = require("./model")
local tui = require("./tui")
local ui = require("@ui")
local gui = require("./gui")

return vett.package({
    name = "settings",
    version = "1.0.0",
    description = "Global and per-project settings",
    -- `exec`: settings such as `apps.editor` name programs to run.
    caps = { "store_read", "store_write", "exec" },
    tabs = model.tabs,
    views = ui.views({
        tab = "settings",
        tui = { render = tui.render, keys = tui.keys, state = { section = 0, scope = "global" } },
        gui = { render = gui.render, keys = gui.keys, toolbar = gui.toolbar, state = { section = 0, scope = "global", detail = true } },
    }),
})
