--!strict
-- The prs desktop views: layout, detail pane, wizards, keys and toolbar.

local ui = require("@ui")

local M = {}

local RULES = {
    { "ci_failing", "CI failing", "danger" },
    { "conflict", "Conflict", "danger" },
    { "changes_requested", "Changes requested", "warning" },
    { "unresolved", "Unresolved threads", "info" },
    { "stale", "Stale", "muted" },
}

-- Showing only yours, the author column says nothing.
-- Text left-aligned.
local TABLE = { align = "left" }

local MINE_COLUMNS = { "id", "title", "needs", "updated" }

local EFFORTS = { "medium", "low", "high", "max" }
local PRIORITIES = { "normal", "high", "low" }
local METHODS = { "squash", "merge", "rebase" }

local function checks_tone(r): string?
    if ui.v(r.conflict) == true or ui.s(r.ci) == "failure" then
        return "danger"
    elseif ui.s(r.ci) == "pending" then
        return "warning"
    elseif ui.s(r.ci) == "success" then
        return "success"
    end
    return nil
end

function M.ref(r): string
    return ui.s(r.repo) .. "#" .. ui.s(r.number)
end

-- Why `action` does not apply to the row, or nil when it does. Keys say the reason
-- instead of acting; the toolbar and the detail's key line leave the action out.
function M.blocked(r, action: string): string?
    if action == "merge" then
        if ui.s(r.stage) == "draft" then
            return "a draft cannot be merged: mark it ready first (d)"
        elseif ui.v(r.conflict) == true then
            return "it conflicts with " .. ui.s(r.base) .. ": rebase or merge the base first"
        end
    elseif action == "failing" then
        if ui.empty(r.failed_url) then
            return "no failing check with a link"
        end
    elseif action == "status" then
        if ui.empty(r.status) then
            return "it is not on a project board"
        end
    end
    return nil
end

-- A key that runs `f` on the focused row unless `action` is blocked for it.
local function guarded(action: string, f: (any, any, any) -> any)
    return ui.on_row("pull request", function(model, state, r)
        local why = M.blocked(r, action)
        if why then
            return { notify = M.ref(r) .. ": " .. why }
        end
        return f(model, state, r)
    end)
end

-- The detail pane's pages, in order (`state.page` is 1-based).
M.PAGES = { "Overview", "Checks", "Labels" }

function M.detail(r, state, surface: string?): any
    if r == nil then
        return ui.block("Pull request", ui.nothing("no pull request selected"))
    end
    local review = ui.s(r.review)
    local threads = ui.v(r.unresolved) or 0
    local failing = ui.s(r.ci) == "failure" or ui.v(r.conflict) == true
    local pages = {
        {
            title = "Overview",
            build = function()
                return ui.kv({
                    { "title", ui.s(r.title), if ui.s(r.ci) == "failure" then "danger" else nil },
                    { "branch", ui.s(r.branch) .. " → " .. ui.s(r.base) },
                    { "stage", ui.s(r.stage), if ui.s(r.stage) == "draft" then "muted" else nil },
                    { "status", if ui.empty(r.status) then "- (not on a board)" else ui.s(r.status) },
                    { "author", ui.s(r.author) .. (if ui.v(r.mine) == true then " (you)" else "") },
                    { "needs", ui.s(r.needs), checks_tone(r) },
                    { "url", ui.s(r.url) },
                })
            end,
        },
        {
            title = "Checks",
            badge = if failing then "!" elseif threads > 0 then tostring(threads) else nil,
            tone = if failing then "danger" elseif review == "changes_requested" then "warning" else nil,
            build = function()
                return ui.kv({
                    { "checks", ui.s(r.checks), checks_tone(r) },
                    { "runs", ui.s(r.ci_total) .. " total, " .. ui.s(r.ci_pending) .. " running" },
                    { "failing", if ui.empty(r.failed) then "none" else ui.s(r.failed), if ui.empty(r.failed) then nil else "danger" },
                    { "conflicts", if ui.v(r.conflict) == true then "conflicting: rebase or merge the base" else "none", if ui.v(r.conflict) == true then "danger" else nil },
                    { "review", review, if review == "changes_requested" then "warning" elseif review == "approved" then "success" else nil },
                    { "changes by", ui.s(r.changes_by), "warning" },
                    { "threads", if threads > 0 then ui.s(r.unresolved) .. " unresolved" else "", "info" },
                })
            end,
        },
        {
            title = "Labels",
            build = function()
                return ui.kv({
                    { "labels", if ui.empty(r.labels) then "none" else ui.s(r.labels) },
                    { "milestone", if ui.empty(r.milestone) then "none" else ui.s(r.milestone) },
                })
            end,
        },
    }
    return ui.block(
        "PR " .. M.ref(r),
        ui.paged(pages, "page", state or {})
    )
end

function M.wizard(model, state): any
    local r = model.focused
    local mode = state.mode
    if r == nil then
        return nil
    end
    if mode == "review" then
        local n = #ui.rows(model)
        local title = if n > 1 then string.format("Review %d pull requests", n) else "Review " .. M.ref(r)
        return ui.block(title, ui.form("review", {
            ui.field("effort", "effort", "select", { options = EFFORTS, value = "medium" }),
            ui.field("model", "model (empty: default)", "text"),
            ui.field("priority", "priority", "select", { options = PRIORITIES, value = "normal" }),
            ui.field("agents", "agents (how many; empty: the profile's)", "text"),
            ui.field("force_over_cap", "start even over the cost cap", "check", { value = false }),
        }, "Start", "review"))
    elseif mode == "merge" then
        return ui.block("Merge " .. M.ref(r) .. "?", ui.form("merge", {
            ui.field("method", "method", "select", { options = METHODS, value = "squash" }),
            ui.field("stack", "merge the stack below it too", "check", { value = false }),
            ui.field("force", "merge despite failing checks", "check", { value = false }),
        }, "Merge", "merge"), "warning")
    elseif mode == "milestone" then
        return ui.block("Milestone of " .. M.ref(r), ui.form("milestone", {
            ui.field("milestone", "milestone (title)", "text", { value = ui.s(r.milestone) }),
        }, "Set", "milestone"))
    elseif mode == "labels" then
        return ui.block("Labels of " .. M.ref(r) .. " (now: " .. (if ui.empty(r.labels) then "none" else ui.s(r.labels)) .. ")", ui.form("labels", {
            ui.field("edit", "+add -remove", "text", { required = true }),
        }, "Apply", "labels"))
    elseif mode == "assign" then
        local n = #ui.rows(model)
        return ui.block(if n > 1 then string.format("Assign %d pull requests", n) else "Assign " .. M.ref(r), ui.form("assign", {
            ui.field("add", "logins (space separated)", "text", { required = true }),
        }, "Assign", "assign"))
    elseif mode == "status" then
        return ui.block("Board status of " .. M.ref(r) .. " (now: " .. ui.s(r.status) .. ")", ui.form("status", {
            ui.field("status", "status (a column of the board)", "text", { required = true, value = ui.s(r.status) }),
        }, "Set", "status"))
    elseif mode == "comment" then
        return ui.block("Comment on " .. M.ref(r), ui.form("comment", {
            ui.field("body", "comment (markdown)", "text", { required = true }),
        }, "Post", "comment"))
    elseif mode == "issue" then
        return ui.block("New issue in " .. ui.s(r.repo), ui.form("issue", {
            ui.field("title", "title", "text", { required = true }),
            ui.field("body", "body", "text"),
            ui.field("labels", "labels (space separated)", "text"),
            ui.field("milestone", "milestone", "text", { value = ui.s(r.milestone) }),
        }, "Create", "issue"))
    end
    return nil
end

function M.render(model, state, surface: string): any
    return ui.page({
        header = ui.counts(model, RULES),
        main = ui.block(ui.title(model, if model.query ~= "" then model.query else nil), (if string.find(model.query or "", "is:mine", 1, true)
            then ui.tbl(MINE_COLUMNS, "no open pull requests of yours (a: everyone's)", nil, TABLE)
            else ui.tbl(nil, "no open pull requests", nil, TABLE))),
        actions = M.actions(model, state),
        detail = if state.detail then M.detail(model.focused, state, surface) else nil,
        wizard = M.wizard(model, state),
    })
end

local function opener(mode: string, prefill: (any) -> any)
    return ui.on_row("pull request", function(_model, state, r)
        return ui.open(state, mode, prefill(r))
    end)
end

-- The query with `is:mine` added, or removed when it is there.
local function toggled_mine(model): string
    local q = model.query or ""
    if string.find(q, "is:mine", 1, true) then
        q = string.gsub(string.gsub(q, "is:mine", ""), "^%s+", "")
    else
        q = "is:mine " .. q
    end
    return (string.gsub(q, "%s+$", ""))
end

function M.keys(surface: string): any
    local inspect = {
        scope = "item",
        short = "inspect",
        help = "show or hide the PR's details: overview, checks and labels",
        run = function(_model, state)
            return { state = ui.set(state, { detail = not state.detail }) }
        end,
    }
    local keys = {
        enter = inspect,
        v = inspect,
        esc = ui.esc_key(),
        o = {
            scope = "item",
            short = "open",
            help = "open the PR in the browser",
            run = ui.on_row("pull request", function(_m, _s, r)
                return { open_url = ui.s(r.url) }
            end),
        },
        f = {
            scope = "item",
            short = "failing check",
            help = "open the first failing CI check in the browser",
            run = guarded("failing", function(_m, _s, r)
                return { open_url = ui.s(r.failed_url) }
            end),
        },
        a = {
            short = "mine/all",
            help = "show only your PRs, or everyone's open PRs in your projects",
            run = function(model, _state)
                return { query = toggled_mine(model) }
            end,
        },
        c = { scope = "item", short = "comment", help = "post a comment on the PR", run = opener("comment", function(_r) return {} end) },
        y = {
            scope = "item",
            short = "copy url",
            help = "copy the PR's URL to the clipboard",
            run = ui.on_row("pull request", function(_m, _s, r)
                return { copy = ui.s(r.url) }
            end),
        },
        s = { scope = "item", short = "review", help = "start an agent review of the selected PRs", run = opener("review", function(_r) return { effort = "medium", priority = "normal" } end) },
        l = {
            scope = "item",
            short = "task",
            help = "create a task on the PR's branch, to launch from Tasks",
            run = ui.on_row("pull request", function(_m, _s, r)
                return { action = "task", rows = { r.id }, notify = "creating a task for " .. M.ref(r) .. "; launch it from Tasks" }
            end),
        },
        M = {
            scope = "item",
            short = "merge",
            help = "merge the PR (asks first); not for drafts or conflicting PRs",
            run = guarded("merge", function(_m, state, _r)
                return ui.open(state, "merge", { method = "squash" })
            end),
        },
        A = { scope = "item", short = "assign", help = "add assignees to the selected PRs", run = opener("assign", function(_r) return {} end) },
        B = {
            scope = "item",
            short = "board status",
            help = "move the PR on its project board",
            run = guarded("status", function(_m, state, r)
                return ui.open(state, "status", { status = ui.s(r.status) })
            end),
        },
        d = ui.action_key("mark the PR as draft, or as ready for review", "draft", nil, "draft"),
        m = { scope = "item", short = "milestone", help = "set the PR's milestone", run = opener("milestone", function(r) return { milestone = ui.s(r.milestone) } end) },
        L = { scope = "item", short = "labels", help = "add or remove the PR's labels", run = opener("labels", function(_r) return {} end) },
        I = { scope = "item", short = "issue", help = "open a new issue in the PR's repository", run = opener("issue", function(r) return { milestone = ui.s(r.milestone) } end) },
    }
    -- The TUI pages the detail with keys; the GUI's page titles are clickable.
    if surface == "tui" then
        for k, v in ui.page_keys(#M.PAGES, "page", function(state) return state.detail == true end) do
            keys[k] = v
        end
    end
    return keys
end

-- The tab's own actions, above the page.
function M.toolbar(model, _state): any
    local mine = string.find(model.query or "", "is:mine", 1, true) ~= nil
    return ui.toolbar({
        { type = "button", label = if mine then "Show everyone's" else "Show mine", effect = { query = toggled_mine(model) } },
    })
end

-- What the highlighted pull request can do.
function M.actions(model, state): any
    local r = model.focused
    local items: { any } = {}
    if r then
        local function open(mode)
            return { state = ui.set(state, { mode = mode }) }
        end
        table.insert(items, { type = "button", variant = "primary", label = "Review", effect = open("review") })
        table.insert(items, { type = "button", label = "Task", effect = { action = "task", rows = { r.id } } })
        table.insert(items, { type = "button", label = "Comment", effect = open("comment") })
        if not ui.empty(r.failed_url) then
            table.insert(items, { type = "link", text = "Failing check", url = ui.s(r.failed_url) })
        end
        if M.blocked(r, "merge") == nil then
            table.insert(items, { type = "button", label = "Merge", effect = open("merge") })
        end
        table.insert(items, { type = "button", label = if ui.s(r.stage) == "draft" then "Ready" else "Draft", effect = { action = "draft", rows = { r.id } } })
        table.insert(items, { type = "button", label = "Assign", effect = open("assign") })
        if M.blocked(r, "status") == nil then
            table.insert(items, { type = "button", label = "Board status", effect = open("status") })
        end
        table.insert(items, { type = "button", label = "Milestone", effect = open("milestone") })
        table.insert(items, { type = "button", label = "Labels", effect = open("labels") })
        table.insert(items, { type = "button", label = "New issue", effect = open("issue") })
        table.insert(items, { type = "link", text = "Open on GitHub", url = ui.s(r.url) })
    end
    return ui.toolbar(items)
end

return M
