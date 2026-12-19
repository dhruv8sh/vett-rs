--!strict
-- Worktrees: the model is in `model.luau`, the views from `@ui` over `common.luau`.

local model = require("./model")
local common = require("./common")
local ui = require("@ui")
local gui = require("./gui")

return vett.package({
    name = "worktrees",
    version = "1.0.0",
    description = "Worktrees of registered projects, their agents and what can be removed",
    caps = { "vcs_read", "vcs_write", "store_read", "fs_read" },
    tabs = model.tabs,
    views = ui.views({
        tab = "worktrees",
        render = common.render,
        keys = common.keys,
        toolbar = gui.toolbar,
        tui = { detail = false },
        gui = { detail = true },
    }),
})
