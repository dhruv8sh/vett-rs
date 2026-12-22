--!strict
-- The milestones desktop views: layout, detail pane, wizards, keys and toolbar.
-- the `milestone_items` tab (issues and pull requests of the open milestones, item edits).

local ui = require("@ui")

local M = {}

local MILESTONE_RULES = {
    { "overdue", "Overdue", "danger" },
    { "high_open", "P0/P1 open", "warning" },
    { "done", "Ready to close", "success" },
}

local ITEM_RULES = {
    { "blocked", "Blocked", "warning" },
    { "no_pr", "No PR", "muted" },
}

local BUMPS = { "patch", "minor", "major" }

-- `YYYY-MM-DD` of an RFC 3339 cell.
local function day(cell): string
    local s = ui.s(cell)
    return string.sub(s, 1, 10)
end

-- The repositories of the rows (the focused row's first).
local function repos(model): { string }
    local seen, out = {}, {}
    local function add(r: string)
        if r ~= "" and not seen[r] then
            seen[r] = true
            table.insert(out, r)
        end
    end
    if model.focused then
        add(ui.s(model.focused.repo))
    end
    for _, r in model.rows or {} do
        add(ui.s(r.repo))
    end
    return out
end

-- The other open milestones of `r`'s repository.
local function others(model, r): { string }
    local out = {}
    for _, o in model.rows or {} do
        if o.id ~= r.id and ui.s(o.repo) == ui.s(r.repo) and ui.s(o.state) == "open" then
            table.insert(out, ui.s(o.title))
        end
    end
    return out
end

local function state_tone(s: string): string?
    if s == "open" then
        return "success"
    elseif s == "merged" then
        return "info"
    elseif s == "closed" then
        return "muted"
    end
    return nil
end

-- ---------------------------------------------------------------- milestones

function M.milestone_detail(r): any
    if r == nil then
        return ui.block("Milestone", ui.nothing("no milestone selected"))
    end
    local open, closed = ui.v(r.open) or 0, ui.v(r.closed) or 0
    local progress = (ui.v(r.progress) or 0) / 100
    local due = day(r.due)
    local tag = r.tag
    local overdue = tag ~= nil and tag.rule == "overdue"
    local cards = ui.grid({
        ui.card("open", { value = tostring(open), tone = if open > 0 then "info" else nil }),
        ui.card("closed", { value = tostring(closed), tone = "success" }),
        ui.card("overdue", { value = if overdue then "yes" else "no", subtitle = if due == "" then "no due date" else due, tone = if overdue then "danger" else nil }),
        ui.card("progress", {
            value = string.format("%d%%", ui.v(r.progress) or 0),
            child = { type = "progress", value = math.clamp(progress, 0, 1), label = "" },
        }),
    }, 4, { gap = 1 })
    local children: { any } = {
        cards,
        ui.kv({
            { "repo", ui.s(r.repo) },
            { "project", ui.s(r.project) },
            { "title", ui.s(r.title) },
            { "state", ui.s(r.state), state_tone(ui.s(r.state)) },
            { "due", if due == "" then "no due date" else due, if overdue then "danger" else nil },
            { "p0/p1", ui.s(r.high), if (ui.v(r.high) or 0) > 0 then "warning" else nil },
            { "url", ui.s(r.url) },
        }),
    }
    local sizes = { ui.len(5), ui.fill() }
    if not ui.empty(r.description) then
        table.insert(children, ui.block("description", ui.md(ui.s(r.description))))
        table.insert(sizes, ui.len(6))
    end
    return ui.block(ui.s(r.repo) .. " · " .. ui.s(r.title), ui.col(children, sizes))
end

function M.milestone_wizard(model, state): any
    local mode, r = state.mode, model.focused
    if mode == "new" then
        return ui.block(
            "New milestone",
            ui.form("new", {
                ui.field("repo", "repo", "select", { options = repos(model), required = true }),
                ui.field("title", "title (empty: the next version)", "text"),
                ui.field("bump", "next version bump", "select", { options = BUMPS, value = "minor" }),
                ui.field("due_on", "due (YYYY-MM-DD)", "text"),
                ui.field("description", "description", "text"),
            }, "Create (asks first)", "new")
        )
    elseif mode == "edit" and r then
        return ui.block(
            "Edit " .. ui.s(r.title) .. " in " .. ui.s(r.repo),
            ui.form("edit", {
                ui.field("title", "title", "text", { value = ui.s(r.title) }),
                ui.field("due_on", "due (YYYY-MM-DD)", "text", { value = day(r.due) }),
                ui.field("clear_due", "clear the due date", "check", { value = false }),
                ui.field("description", "description", "text", { value = ui.s(r.description) }),
            }, "Save", "edit")
        )
    elseif mode == "roll" and r then
        return ui.block(
            "Roll the open items of " .. ui.s(r.title) .. " into",
            ui.form("roll", {
                ui.field("to", "milestone", "select", { options = others(model, r), required = true }),
            }, "Move", "roll")
        )
    elseif mode == "close" and r then
        local opts = { "" }
        for _, o in others(model, r) do
            table.insert(opts, o)
        end
        return ui.block(
            string.format("Close %s: %s open", ui.s(r.title), ui.s(r.open)),
            ui.form("close", {
                ui.field("roll_to", "roll open items into (empty: leave them)", "select", { options = opts, value = "" }),
                ui.field("force", "close with open items", "check", { value = false }),
            }, "Close (asks first)", "close"),
            "warning"
        )
    elseif mode == "issue" and r then
        return ui.block(
            "New issue in " .. ui.s(r.title) .. " (the agent drafts it)",
            ui.form("issue", {
                ui.field("description", "what is it about", "text", { required = true }),
                ui.field("title", "title (empty: drafted)", "text"),
                ui.field("labels", "labels", "text"),
            }, "Draft and open (asks first)", "issue")
        )
    end
    return nil
end

function M.milestones(model, state, surface: string): any
    return ui.page({
        header = ui.counts(model, MILESTONE_RULES),
        main = ui.block(ui.title(model, if model.query ~= "" then model.query else nil), ui.tbl(nil, "no milestones: n creates one", nil, { align = "left" })),
        actions = M.milestone_actions(model, state),
        detail = if state.detail then M.milestone_detail(model.focused) else nil,
        wizard = M.milestone_wizard(model, state),
    })
end

function M.milestone_keys(): any
    return {
        enter = {
            scope = "item",
            short = "items",
            help = "list the milestone's items",
            run = ui.on_row("milestone", function(_model, _state, r)
                return {
                    open_tab = "milestone_items",
                    notify = "items of " .. ui.s(r.title) .. ": filter with milestone:" .. ui.s(r.title),
                }
            end),
        },
        i = {
            scope = "item",
            short = "details",
            help = "show or hide the milestone's details",
            run = function(_model, state)
                return { state = ui.set(state, { detail = not state.detail }) }
            end,
        },
        esc = ui.esc_key(),
        o = {
            scope = "item",
            short = "open",
            help = "open the milestone in the browser",
            run = ui.on_row("milestone", function(_model, _state, r)
                return { open_url = ui.s(r.url) }
            end),
        },
        n = {
            short = "new",
            help = "new milestone: the next version, or a typed title",
            run = function(model, state)
                local r = model.focused
                return ui.open(state, "new", { repo = if r then ui.s(r.repo) else nil, bump = "minor" })
            end,
        },
        e = {
            scope = "item",
            short = "edit",
            help = "edit the milestone's title, due date and description",
            run = ui.on_row("milestone", function(_model, state, r)
                return ui.open(state, "edit", {
                    title = ui.s(r.title),
                    due_on = day(r.due),
                    description = ui.s(r.description),
                    clear_due = false,
                })
            end),
        },
        R = {
            scope = "item",
            short = "roll",
            help = "roll the open items into another milestone",
            run = ui.on_row("milestone", function(model, state, r)
                if (ui.v(r.open) or 0) == 0 then
                    return { notify = ui.s(r.title) .. " has no open items to move" }
                end
                if #others(model, r) == 0 then
                    return { notify = "no other open milestone in " .. ui.s(r.repo) }
                end
                return ui.open(state, "roll", { to = others(model, r)[1] })
            end),
        },
        x = {
            scope = "item",
            short = "close",
            help = "close the milestone (rolling or leaving its open items)",
            run = ui.on_row("milestone", function(_model, state, r)
                if ui.s(r.state) == "closed" then
                    return { notify = ui.s(r.title) .. " is already closed" }
                end
                return ui.open(state, "close", { roll_to = "", force = false })
            end),
        },
        O = {
            scope = "item",
            short = "reopen",
            help = "reopen the milestone",
            run = ui.on_row("milestone", function(_model, _state, r)
                if ui.s(r.state) == "open" then
                    return { notify = ui.s(r.title) .. " is already open" }
                end
                return { action = "reopen", rows = { r.id } }
            end),
        },
        I = {
            scope = "item",
            short = "issue",
            help = "create a new issue in the milestone (the agent drafts it)",
            run = ui.on_row("milestone", function(_model, state, _r)
                return ui.open(state, "issue", {})
            end),
        },
    }
end

-- ---------------------------------------------------------------- items

local function glyph(r): string
    local s = ui.s(r.state)
    if s == "merged" then
        return "◆"
    elseif s == "closed" then
        return "✕"
    end
    return "●"
end

function M.item_detail(r): any
    if r == nil then
        return ui.block("Item", ui.nothing("no item selected"))
    end
    local kind = if ui.s(r.kind) == "pr" then "PR" else "Issue"
    return ui.block(
        string.format("%s %s#%s", kind, ui.s(r.repo), ui.s(r.number)),
        ui.col({
            ui.kv({
                { "title", ui.s(r.title) },
                { "state", glyph(r) .. " " .. ui.s(r.state), state_tone(ui.s(r.state)) },
                { "author", if ui.empty(r.author) then "" else "@" .. ui.s(r.author) },
                { "milestone", ui.s(r.milestone) },
                { "labels", ui.s(r.labels) },
                { "board", ui.s(r.status) },
                { "parent", if ui.empty(r.parent) then "" else "#" .. ui.s(r.parent) },
                { "blocked by", ui.s(r.blocked_by), "warning" },
                { "PRs", ui.s(r.prs) },
                { "URL", ui.s(r.url) },
            }),
        }, { ui.fill() })
    )
end

function M.item_wizard(model, state): any
    local mode, r = state.mode, model.focused
    if r == nil then
        return nil
    end
    local what = string.format("%s#%s", ui.s(r.repo), ui.s(r.number))
    if mode == "milestone" then
        return ui.block("Milestone of " .. what, ui.form("milestone", {
            ui.field("milestone", "milestone (empty: none)", "text", { value = ui.s(r.milestone) }),
        }, "Set (asks first)", "milestone"))
    elseif mode == "labels" then
        return ui.block("Labels of " .. what .. ": " .. ui.s(r.labels), ui.form("labels", {
            ui.field("edit", "+add -remove", "text", { required = true }),
        }, "Apply", "labels"))
    elseif mode == "parent" then
        return ui.block("Parent of " .. what, ui.form("parent", {
            ui.field("parent", "parent issue #", "text", { value = ui.s(r.parent), required = true }),
        }, "Set", "parent"))
    elseif mode == "blocker" then
        return ui.block("Blockers of " .. what .. ": " .. ui.s(r.blocked_by), ui.form("blocker", {
            ui.field("by", "issue #", "text", { required = true }),
            ui.field("blocked", "blocked by it (off: remove)", "check", { value = true }),
        }, "Apply", "blocker"))
    elseif mode == "task" then
        return ui.block("Task for " .. what, ui.form("task", {
            ui.field("name", "name", "text", { value = string.format("issue %s %s", ui.s(r.number), ui.s(r.title)) }),
            ui.field("base", "base (empty: default, auto: the agent picks)", "text", { value = "auto" }),
            ui.field("priority", "priority", "select", { options = { "urgent", "high", "normal", "low" }, value = "normal" }),
        }, "Create task", "task"))
    end
    return nil
end

function M.items(model, state, surface: string): any
    return ui.page({
        header = ui.counts(model, ITEM_RULES),
        main = ui.block(ui.title(model, if model.query ~= "" then model.query else nil), ui.tbl(nil, "no open milestone items", nil, { align = "left" })),
        actions = M.item_actions(model, state),
        detail = if state.detail then M.item_detail(model.focused) else nil,
        wizard = M.item_wizard(model, state),
    })
end

local function item_form(mode: string, values: (any) -> any, issues_only: boolean?): any
    return ui.on_row("item", function(_model, state, r)
        if issues_only and ui.s(r.kind) == "pr" then
            return { notify = "only issues have " .. mode .. "s" }
        end
        return ui.open(state, mode, values(r))
    end)
end

function M.item_keys(): any
    return {
        enter = {
            scope = "item",
            short = "inspect",
            help = "show or hide the item's details",
            run = function(_model, state)
                return { state = ui.set(state, { detail = not state.detail }) }
            end,
        },
        esc = ui.esc_key(),
        o = {
            scope = "item",
            short = "open",
            help = "open the item in the browser",
            run = ui.on_row("item", function(_model, _state, r)
                return { open_url = ui.s(r.url) }
            end),
        },
        l = {
            scope = "item",
            short = "task",
            help = "start a task for the issue",
            run = item_form("task", function(r)
                return { name = string.format("issue %s %s", ui.s(r.number), ui.s(r.title)), base = "auto", priority = "normal" }
            end, true),
        },
        m = {
            scope = "item",
            short = "milestone",
            help = "set the item's milestone (asks first)",
            run = item_form("milestone", function(r)
                return { milestone = ui.s(r.milestone) }
            end),
        },
        L = {
            scope = "item",
            short = "labels",
            help = "add or remove the item's labels",
            run = item_form("labels", function(_r)
                return {}
            end),
        },
        P = {
            scope = "item",
            short = "parent",
            help = "set the item's sub-issue parent",
            run = item_form("parent", function(r)
                return { parent = ui.s(r.parent) }
            end, true),
        },
        B = {
            scope = "item",
            short = "blockers",
            help = "add or remove the item's blockers",
            run = item_form("blocker", function(_r)
                return { blocked = true }
            end, true),
        },
        M = {
            short = "back",
            help = "go back to the milestones",
            run = function()
                return { open_tab = "milestones" }
            end,
        },
    }
end

-- The tabs' own actions, above the page.
function M.milestone_toolbar(_model, state): any
    return ui.toolbar({
        { type = "button", variant = "primary", label = "New milestone", effect = ui.open(state, "new", { bump = "minor" }) },
    })
end

-- What the highlighted milestone can do.
function M.milestone_actions(model, state): any
    local r = model.focused
    if r == nil then
        return nil
    end
    local b: { any } = {
        { type = "button", label = "Items", effect = { open_tab = "milestone_items" } },
        { type = "button", label = "Edit", effect = ui.open(state, "edit", {
            title = ui.s(r.title),
            due_on = day(r.due),
            description = ui.s(r.description),
            clear_due = false,
        }) },
        { type = "button", label = "New issue", effect = ui.open(state, "issue", {}) },
    }
    if ui.s(r.state) == "closed" then
        table.insert(b, { type = "button", label = "Reopen", effect = { action = "reopen", rows = { r.id } } })
    else
        table.insert(b, { type = "button", label = "Close", effect = ui.open(state, "close", { roll_to = "", force = false }) })
    end
    if not ui.empty(r.url) then
        table.insert(b, { type = "link", text = "Open on GitHub", url = ui.s(r.url) })
    end
    return ui.toolbar(b)
end

function M.item_toolbar(_model): any
    return ui.toolbar({ { type = "button", label = "Milestones", effect = { open_tab = "milestones" } } })
end

-- What the highlighted issue or pull request can do.
function M.item_actions(model, state): any
    local r = model.focused
    if r == nil then
        return nil
    end
    local b: { any } = {}
    if ui.s(r.kind) ~= "pr" then
        table.insert(b, { type = "button", variant = "primary", label = "Task", effect = ui.open(state, "task", {
            name = string.format("issue %s %s", ui.s(r.number), ui.s(r.title)),
            base = "auto",
            priority = "normal",
        }) })
    end
    table.insert(b, { type = "button", label = "Milestone", effect = ui.open(state, "milestone", { milestone = ui.s(r.milestone) }) })
    table.insert(b, { type = "button", label = "Labels", effect = ui.open(state, "labels", {}) })
    if not ui.empty(r.url) then
        table.insert(b, { type = "link", text = "Open on GitHub", url = ui.s(r.url) })
    end
    return ui.toolbar(b)
end

return M
