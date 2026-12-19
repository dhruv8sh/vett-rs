--!strict
-- Settings: the model is in `model.luau`, the views in `tui.luau` and `gui.luau`.

local model = require("./model")

return vett.package({
    name = "settings",
    version = "1.0.0",
    description = "Global and per-project settings",
    -- `exec`: settings such as `apps.editor` name programs to run.
    caps = { "store_read", "store_write", "exec" },
    tabs = model.tabs,
    views = {
        ["settings.tui"] = require("./tui"),
        ["settings.gui"] = require("./gui"),
    },
})
