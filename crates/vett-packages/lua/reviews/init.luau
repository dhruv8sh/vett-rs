--!strict
-- Reviews: the models are in `model.luau`, the views from `@ui` over `tui.luau` and `gui.luau`.

local model = require("./model")
local tui = require("./tui")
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
            tui = { render = tui.requests_render, keys = tui.requests_keys, state = { detail = false } },
            gui = { render = gui.requests_render, keys = gui.requests_keys, toolbar = gui.requests_toolbar, state = { detail = true } },
        }),
        ui.views({
            tab = "review_runs",
            tui = { render = tui.runs_render, keys = tui.runs_keys, state = { detail = false } },
            gui = { render = gui.runs_render, keys = gui.runs_keys, toolbar = gui.runs_toolbar, state = { detail = true } },
        })
    ),
})
