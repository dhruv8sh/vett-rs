--!strict
-- The boards views' shared logic (GitHub Projects views: the old milestones "project
-- views"): table, item detail, item edits and keys.

local ui = require("./ui")

local M = {}

local RULES = { { "blocked", "Blocked", "warning" } }

-- The board statuses seen in the rows, for the status picker.
local function statuses(model): { string }
    local seen, out = {}, {}
    for _, r in model.rows or {} do
        local s = ui.s(r.status)
        if s ~= "" and not seen[s] then
            seen[s] = true
            table.insert(out, s)
        end
    end
    return out
end

function M.detail(r): any
    if r == nil then
        return ui.block("Item", ui.nothing("no item selected"))
    end
    return ui.block(
        string.format("%s#%s", ui.s(r.repo), ui.s(r.number)),
        ui.col({
            ui.kv({
                { "title", ui.s(r.title) },
                { "board", string.format("%s · %s", ui.s(r.board), ui.s(r.view)) },
                { "status", ui.s(r.status), "info" },
                { "priority", ui.s(r.priority) },
                { "state", ui.s(r.state) },
                { "who", ui.s(r.who) },
                { "milestone", ui.s(r.milestone) },
                { "labels", ui.s(r.labels) },
                { "parent", if ui.empty(r.parent) then "" else "#" .. ui.s(r.parent) },
                { "blocked by", ui.s(r.blocked_by), "warning" },
                { "PRs", ui.s(r.prs) },
                { "URL", ui.s(r.url) },
            }),
            ui.text("o open · l task · S status · m milestone · L labels", "muted"),
        }, { ui.fill(), ui.len(1) })
    )
end

function M.wizard(model, state): any
    local mode, r = state.mode, model.focused
    if r == nil then
        return nil
    end
    local what = string.format("%s#%s", ui.s(r.repo), ui.s(r.number))
    if mode == "status" then
        local opts = statuses(model)
        return ui.block("Status of " .. what, ui.form("status", {
            ui.field("status", "status", "select", { options = opts, value = ui.s(r.status), required = true }),
        }, "Set (asks first)", "status"))
    elseif mode == "milestone" then
        return ui.block("Milestone of " .. what, ui.form("milestone", {
            ui.field("milestone", "milestone (empty: none)", "text", { value = ui.s(r.milestone) }),
        }, "Set (asks first)", "milestone"))
    elseif mode == "labels" then
        return ui.block("Labels of " .. what .. ": " .. ui.s(r.labels), ui.form("labels", {
            ui.field("edit", "+add -remove", "text", { required = true }),
        }, "Apply (asks first)", "labels"))
    elseif mode == "task" then
        return ui.block("Task for " .. what, ui.form("task", {
            ui.field("name", "name", "text", { value = string.format("issue %s %s", ui.s(r.number), ui.s(r.title)) }),
            ui.field("base", "base (empty: default, auto: the agent picks)", "text", { value = "auto" }),
            ui.field("priority", "priority", "select", { options = { "urgent", "high", "normal", "low" }, value = "normal" }),
        }, "Create task", "task"))
    end
    return nil
end

function M.render(model, state, surface: string): any
    return ui.page({
        header = ui.counts(model, RULES),
        main = ui.block(ui.title(model, if model.query ~= "" then model.query else nil), ui.tbl(nil, "no board items (view:<name> narrows to one view)")),
        detail = if state.detail then M.detail(model.focused) else nil,
        wizard = M.wizard(model, state),
        wizard_height = if surface == "gui" then 14 else 8,
    })
end

local function on_item(mode: string, values: (any) -> any): any
    return ui.on_row("item", function(_model, state, r)
        return ui.open(state, mode, values(r))
    end)
end

function M.keys(): any
    return {
        enter = {
            short = "inspect",
            help = "show or hide the item's details",
            run = function(_model, state)
                return { state = ui.set(state, { detail = not state.detail }) }
            end,
        },
        esc = ui.esc_key(),
        o = {
            short = "open",
            help = "open the item in the browser",
            run = ui.on_row("item", function(_model, _state, r)
                return { open_url = ui.s(r.url) }
            end),
        },
        l = {
            short = "task",
            help = "start a task for the issue",
            run = on_item("task", function(r)
                return { name = string.format("issue %s %s", ui.s(r.number), ui.s(r.title)), base = "auto", priority = "normal" }
            end),
        },
        S = {
            short = "status",
            help = "set the item's board status (asks first)",
            run = on_item("status", function(r)
                return { status = ui.s(r.status) }
            end),
        },
        m = {
            short = "milestone",
            help = "set the item's milestone (asks first)",
            run = on_item("milestone", function(r)
                return { milestone = ui.s(r.milestone) }
            end),
        },
        L = { short = "labels", help = "add or remove the item's labels (asks first)", run = on_item("labels", function() return {} end) },
        M = {
            short = "back",
            help = "go back to the milestones",
            run = function()
                return { open_tab = "milestones" }
            end,
        },
    }
end

function M.toolbar(model): any
    local r = model.focused
    local b: { any } = { { type = "button", label = "Milestones", effect = { open_tab = "milestones" } } }
    if r then
        table.insert(b, { type = "button", label = "Task", effect = { state = { mode = "task" } } })
        table.insert(b, { type = "button", label = "Status", effect = { state = { mode = "status" } } })
        table.insert(b, { type = "button", label = "Labels", effect = { state = { mode = "labels" } } })
        if not ui.empty(r.url) then
            table.insert(b, { type = "link", text = "Open on GitHub", url = ui.s(r.url) })
        end
    end
    return ui.toolbar(b)
end

return M
