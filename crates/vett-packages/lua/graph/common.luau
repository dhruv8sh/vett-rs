--!strict
-- The issue graph views' shared logic: the table, the dependency tree (epics and their
-- sub-issues, each with its open blockers), the detail pane, wizards and keys.

local ui = require("./ui")

local M = {}

local RULES = {
    { "critical", "Critical path", "warning" },
    { "blocked", "Blocked", "danger" },
    { "ready", "Ready", "success" },
    { "in_progress", "In progress", "info" },
}

local function status_tone(s: string): string?
    if s == "ready" then
        return "success"
    elseif s == "blocked" then
        return "danger"
    elseif s == "in_progress" then
        return "info"
    elseif s == "epic" then
        return "warning"
    elseif s == "done" then
        return "muted"
    end
    return nil
end

local function node_text(r): string
    local t = string.format("%s %s [%s]", ui.s(r.issue), ui.s(r.title), ui.s(r.status))
    if not ui.empty(r.blocked_by) then
        t = t .. "  ⟵ " .. ui.s(r.blocked_by)
    end
    if ui.v(r.critical) then
        t = t .. "  ★"
    end
    return t
end

-- The tree of the shown issues: an issue under its parent (when shown), roots in row order.
function M.tree(model): any
    local by_issue, children = {}, {}
    for _, r in model.rows or {} do
        by_issue[ui.s(r.issue)] = r
    end
    local roots = {}
    for _, r in model.rows or {} do
        local p = ui.s(r.parent)
        if p ~= "" and by_issue[p] and p ~= ui.s(r.issue) then
            children[p] = children[p] or {}
            table.insert(children[p], r)
        else
            table.insert(roots, r)
        end
    end
    local seen = {}
    local cursor, n = nil, 0
    local focused = model.focused and model.focused.id
    local function node(r): any
        n += 1
        if r.id == focused then
            cursor = n
        end
        seen[r.id] = true
        local kids = {}
        for _, c in children[ui.s(r.issue)] or {} do
            if not seen[c.id] then
                table.insert(kids, node(c))
            end
        end
        return { text = node_text(r), tone = status_tone(ui.s(r.status)), id = r.id, children = if #kids > 0 then kids else nil }
    end
    local nodes = {}
    for _, r in roots do
        table.insert(nodes, node(r))
    end
    if #nodes == 0 then
        -- An empty table can cross as a map; the GUI's tree wants a list.
        return ui.nothing("no issues")
    end
    return { type = "tree", nodes = nodes, cursor = cursor }
end

function M.detail(r): any
    if r == nil then
        return ui.block("Issue", ui.nothing("no issue selected"))
    end
    local s = ui.s(r.status)
    return ui.block(
        ui.s(r.repo) .. "#" .. ui.s(r.number),
        ui.col({
            ui.kv({
                { "title", ui.s(r.title) },
                { "status", s, status_tone(s) },
                { "state", ui.s(r.state) },
                { "author", if ui.empty(r.author) then "" else "@" .. ui.s(r.author) },
                { "assignees", ui.s(r.assignees) },
                { "milestone", ui.s(r.milestone) },
                { "labels", ui.s(r.labels) },
                { "board", ui.s(r.board) },
                { "parent", ui.s(r.parent) },
                { "blocked by", ui.s(r.blocked_by), "danger" },
                { "closing PRs", ui.s(r.prs) },
                { "critical path", if ui.v(r.critical) then "yes" else "", "warning" },
                { "URL", ui.s(r.url) },
            }),
            ui.text("o open · l task · b block · u unblock · m milestone · L labels · x export", "muted"),
        }, { ui.fill(), ui.len(1) })
    )
end

function M.wizard(model, state): any
    local mode, r = state.mode, model.focused
    if mode == "export" then
        return ui.block("Export the graph", ui.form("export", {
            ui.field("path", "file (in a project; .md, .mmd or .dot)", "text", { required = true }),
            ui.field("format", "format", "select", { options = { "md", "mmd", "dot" }, value = "md" }),
            ui.field("milestone", "only this milestone", "text"),
        }, "Export", "export"))
    end
    if r == nil then
        return nil
    end
    local what = ui.s(r.issue)
    if mode == "block" then
        return ui.block(what .. " is blocked by", ui.form("block", {
            ui.field("by", "issue #", "text", { required = true }),
        }, "Block (asks first)", "block"))
    elseif mode == "unblock" then
        local opts = {}
        for _, b in ui.v(r.blocked_by) or {} do
            table.insert(opts, (string.gsub(b, "^.*#", "")))
        end
        return ui.block("Remove a blocker of " .. what, ui.form("unblock", {
            ui.field("by", "blocker #", "select", { options = opts, value = opts[1], required = true }),
        }, "Remove (asks first)", "unblock"))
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
    local main = ui.split(
        "h",
        0.6,
        ui.block(ui.title(model, if model.query ~= "" then model.query else nil), ui.tbl(nil, "no issues match")),
        ui.block("Dependencies", M.tree(model))
    )
    return ui.page({
        header = ui.counts(model, RULES),
        main = main,
        detail = if state.detail then M.detail(model.focused) else nil,
        dir = "v",
        ratio = 0.6,
        wizard = M.wizard(model, state),
        wizard_height = if surface == "gui" then 14 else 8,
    })
end

local function on_issue(mode: string, values: (any) -> any): any
    return ui.on_row("issue", function(_model, state, r)
        return ui.open(state, mode, values(r))
    end)
end

local function open(_model, _state, r): any
    return { open_url = ui.s(r.url) }
end

function M.keys(): any
    return {
        enter = { short = "open", help = "open the issue in the browser", run = ui.on_row("issue", open) },
        o = { short = "open", help = "open the issue in the browser", run = ui.on_row("issue", open) },
        i = {
            short = "details",
            help = "show or hide the issue's details",
            run = function(_model, state)
                return { state = ui.set(state, { detail = not state.detail }) }
            end,
        },
        esc = ui.esc_key(),
        l = {
            short = "task",
            help = "start a task for the issue",
            run = on_issue("task", function(r)
                return { name = string.format("issue %s %s", ui.s(r.number), ui.s(r.title)), base = "auto", priority = "normal" }
            end),
        },
        b = { short = "block", help = "mark the issue as blocked by another (asks first)", run = on_issue("block", function() return {} end) },
        u = {
            short = "unblock",
            help = "remove one of the issue's blockers (asks first)",
            run = ui.on_row("issue", function(_model, state, r)
                if ui.empty(r.blocked_by) then
                    return { notify = ui.s(r.issue) .. " has no open blockers" }
                end
                return ui.open(state, "unblock", {})
            end),
        },
        m = {
            short = "milestone",
            help = "set the issue's milestone (asks first)",
            run = on_issue("milestone", function(r)
                return { milestone = ui.s(r.milestone) }
            end),
        },
        L = { short = "labels", help = "add or remove the issue's labels (asks first)", run = on_issue("labels", function() return {} end) },
        x = {
            short = "export",
            help = "export the shown graph: .md, .mmd or .dot",
            run = function(_model, state)
                return ui.open(state, "export", { format = "md" })
            end,
        },
        F = {
            short = "clear",
            help = "clear the filter",
            run = function()
                return { query = "" }
            end,
        },
    }
end

function M.toolbar(model): any
    local r = model.focused
    local b: { any } = { { type = "button", label = "Export", effect = { state = { mode = "export" }, form = { id = "export", values = { format = "md" } } } } }
    if r then
        table.insert(b, { type = "button", label = "Task", effect = { state = { mode = "task" } } })
        table.insert(b, { type = "button", label = "Blocked by…", effect = { state = { mode = "block" } } })
        table.insert(b, { type = "button", label = "Milestone", effect = { state = { mode = "milestone" } } })
        if not ui.empty(r.url) then
            table.insert(b, { type = "link", text = "Open on GitHub", url = ui.s(r.url) })
        end
    end
    return ui.toolbar(b)
end

return M
