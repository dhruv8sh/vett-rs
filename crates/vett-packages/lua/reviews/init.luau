--!strict
-- Reviews: the models are in `model.luau`, the views from `@ui` over `common.luau`.

local model = require("./model")
local common = require("./common")
local ui = require("@ui")
local gui = require("./gui")

return vett.package({
    name = "reviews",
    version = "1.0.0",
    description = "Review requests, review agents and their drafts",
    caps = { "forge_read", "forge_write", "store_read", "store_write", "agent" },
    tabs = model.tabs,
    commands = model.commands,
    views = ui.all_views(
        ui.views({
            tab = "reviews",
            render = common.requests_render,
            keys = common.requests_keys,
            toolbar = gui.requests_toolbar,
            tui = { detail = false },
            gui = { detail = true },
        }),
        ui.views({
            tab = "review_runs",
            render = common.runs_render,
            keys = common.runs_keys,
            toolbar = gui.runs_toolbar,
            tui = { detail = false },
            gui = { detail = true },
        })
    ),
})
