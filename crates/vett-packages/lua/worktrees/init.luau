--!strict
-- Worktrees: the model is in `model.luau`, the views in `tui.luau` and `gui.luau`.

local model = require("./model")

return vett.package({
    name = "worktrees",
    version = "1.0.0",
    description = "Worktrees of registered projects, their agents and what can be removed",
    caps = { "vcs_read", "vcs_write", "store_read", "fs_read" },
    tabs = model.tabs,
    views = {
        ["worktrees.tui"] = require("./tui"),
        ["worktrees.gui"] = require("./gui"),
    },
})
