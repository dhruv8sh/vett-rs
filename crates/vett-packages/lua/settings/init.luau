--!strict
-- Settings: the model is in `model.luau`, the views from `@ui` over `common.luau`.

local model = require("./model")
local common = require("./common")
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
        render = common.render,
        keys = common.keys,
        toolbar = gui.toolbar,
        tui = { section = 0, scope = "global" },
        gui = { section = 0, scope = "global", detail = true },
    }),
})
