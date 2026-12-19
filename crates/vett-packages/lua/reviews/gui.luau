--!strict
-- The reviews tabs in the desktop app: the terminal layout, the detail pane open, and a
-- toolbar of buttons.

local common = require("./common")
local ui = require("./ui")

local function button(label: string, effect: any): any
    return { type = "button", label = label, effect = effect }
end

local function link(r): any?
    local url = r and ui.s(r.url) or ""
    if url == "" then
        return nil
    end
    return { type = "link", text = ui.s(r.pr), url = url }
end

local function requests_toolbar(model, state): any
    local r = model.focused
    local items: { any } = {}
    if r then
        table.insert(items, button("Start review", { state = ui.set(state, { mode = "start" }) }))
        table.insert(items, button("Milestone", { state = ui.set(state, { mode = "milestone" }) }))
        table.insert(items, button("Labels", { state = ui.set(state, { mode = "labels" }) }))
        local l = link(r)
        if l then
            table.insert(items, l)
        end
    end
    table.insert(items, button("Runs", { open_tab = "review_runs" }))
    return ui.toolbar(items)
end

local function runs_toolbar(model, state): any
    local r = model.focused
    local items: { any } = {}
    if r then
        local st = ui.s(r.state)
        if st == "drafted" then
            table.insert(items, button("Edit draft", {
                state = ui.set(state, { mode = "draft" }),
                form = { id = "draft", values = { verdict = ui.s(r.verdict), summary = ui.s(r.summary) } },
            }))
            table.insert(items, button("Post", { action = "post", rows = { r.id } }))
        end
        if st == "queued" or st == "running" then
            table.insert(items, button("Cancel", { action = "cancel", rows = { r.id } }))
        end
        if st == "failed" or st == "cancelled" then
            table.insert(items, button("Retry", { action = "retry", rows = { r.id } }))
        end
        if st ~= "queued" and st ~= "running" then
            table.insert(items, button("Delete", { action = "delete", rows = { r.id } }))
        end
        local l = link(r)
        if l then
            table.insert(items, l)
        end
    end
    table.insert(items, button("Requests", { open_tab = "reviews" }))
    return ui.toolbar(items)
end

local function with_toolbar(bar, body): any
    return ui.col({ bar, body }, { ui.len(36), ui.fill() })
end

return {
    reviews = {
        init = function(_tab)
            return { detail = true }
        end,
        render = function(model, state)
            return with_toolbar(requests_toolbar(model, state), common.requests_render(model, state, "gui"))
        end,
        keys = common.requests_keys("gui"),
    },
    review_runs = {
        init = function(_tab)
            return { detail = true }
        end,
        render = function(model, state)
            return with_toolbar(runs_toolbar(model, state), common.runs_render(model, state, "gui"))
        end,
        keys = common.runs_keys("gui"),
    },
}
