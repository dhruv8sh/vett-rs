--!strict
-- Pull requests: the model is in `model.luau`.

local model = require("./model")
local tui = require("./tui")
local ui = require("@ui")
local gui = require("./gui")

return vett.package({
    name = "prs",
    version = "1.0.0",
    description = "Open pull requests across registered projects, yours first",
    caps = { "forge_read", "forge_write", "store_read", "store_write", "agent" },
    tabs = model.tabs,
    views = ui.views({
        tab = "prs",
        tui = { render = tui.render, keys = tui.keys, state = { detail = false, page = 1 } },
        gui = { render = gui.render, keys = gui.keys, toolbar = gui.toolbar, state = { detail = true, page = 1 } },
    }),
})
