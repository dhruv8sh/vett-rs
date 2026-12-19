--!strict
-- Reviews: the models are in `model.luau`, the views in `tui.luau` and `gui.luau`.

local model = require("./model")
local tui = require("./tui")
local gui = require("./gui")

return vett.package({
    name = "reviews",
    version = "1.0.0",
    description = "Review requests, review agents and their drafts",
    caps = { "forge_read", "forge_write", "store_read", "store_write", "agent" },
    tabs = model.tabs,
    commands = model.commands,
    views = {
        ["reviews.tui"] = tui.reviews,
        ["reviews.gui"] = gui.reviews,
        ["review_runs.tui"] = tui.review_runs,
        ["review_runs.gui"] = gui.review_runs,
    },
})
