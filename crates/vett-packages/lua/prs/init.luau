--!strict
-- Pull requests: the model is in `model.luau`.

local model = require("./model")
local common = require("./common")
local ui = require("@ui")
local gui = require("./gui")

return vett.package({
    name = "prs",
    version = "1.0.0",
    description = "Your open pull requests across registered projects",
    caps = { "forge_read", "forge_write", "store_read", "store_write", "agent" },
    tabs = model.tabs,
    views = ui.views({
        tab = "prs",
        render = common.render,
        keys = common.keys,
        toolbar = gui.toolbar,
        tui = { detail = false, page = 1 },
        gui = { detail = true, page = 1 },
    }),
})
