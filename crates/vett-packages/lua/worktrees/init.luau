--!strict
-- Worktrees: the model is in `model.luau`.

local model = require("./model")

return vett.package({
    name = "worktrees",
    version = "1.0.0",
    description = "Worktrees of registered projects, their agents and what can be removed",
    caps = { "vcs_read", "vcs_write", "store_read", "fs_read" },
    tabs = model.tabs,
})
