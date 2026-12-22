--!strict
-- Worktrees: the model is in `model.luau`, the views from `@ui` over `tui.luau` and `gui.luau`.

local model = require("./model")
local tui = require("./tui")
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
        tui = { render = tui.render, keys = tui.keys, state = { detail = false } },
        gui = { render = gui.render, keys = gui.keys, toolbar = gui.toolbar, state = { detail = true } },
    }),
})
