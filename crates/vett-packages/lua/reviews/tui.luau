--!strict
-- The reviews tabs in the terminal: `reviews` (requests) and `review_runs`.

local common = require("./common")

return {
    reviews = {
        init = function(_tab)
            return { detail = false }
        end,
        render = function(model, state)
            return common.requests_render(model, state, "tui")
        end,
        keys = common.requests_keys("tui"),
    },
    review_runs = {
        init = function(_tab)
            return { detail = false }
        end,
        render = function(model, state)
            return common.runs_render(model, state, "tui")
        end,
        keys = common.runs_keys("tui"),
    },
}
