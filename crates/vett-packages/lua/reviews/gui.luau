--!strict
-- The reviews desktop views: layout, detail pane, wizards, keys and toolbar.
-- their drafts). `tui.luau` and `gui.luau` call `requests_render/keys` and
-- `runs_render/keys`.

local ui = require("@ui")

local M = {}

local EFFORTS = { "", "low", "medium", "high", "max" }
local PRIORITIES = { "", "urgent", "high", "normal", "low" }
local VERDICTS = { "approve", "request_changes" }

local REQUEST_RULES = {
    { "ci_failing", "CI failing", "danger" },
    { "conflict", "Conflict", "danger" },
    { "drafted", "Draft to post", "info" },
    { "needs_review", "Needs review", "warning" },
}

local RUN_RULES = {
    { "failed", "Failed", "danger" },
    { "drafted", "Ready to post", "info" },
    { "running", "Running", "warning" },
}

local function run_tone(s: string): string?
    if s == "failed" then
        return "danger"
    elseif s == "drafted" then
        return "info"
    elseif s == "running" or s == "queued" then
        return "warning"
    elseif s == "posted" then
        return "success"
    elseif s == "cancelled" then
        return "muted"
    end
    return nil
end

local function ci_tone(ci: string): string?
    if ci == "failure" then
        return "danger"
    elseif ci == "pending" then
        return "warning"
    elseif ci == "success" then
        return "success"
    end
    return nil
end

local function open_url(what: string)
    return ui.on_row(what, function(_model, _state, r)
        local url = ui.s(r.url)
        if url == "" then
            return { notify = "no link for " .. ui.s(r.pr) }
        end
        return { open_url = url }
    end)
end

-- ---------------------------------------------------------------- requests

function M.request_detail(r): any
    if r == nil then
        return ui.block("PR status", ui.nothing("no request selected"))
    end
    local ci = ui.s(r.ci)
    return ui.block(
        "PR status: " .. ui.s(r.pr),
        ui.col({
            ui.text(ui.s(r.title), nil, { bold = true }),
            ui.kv({
                { "author", "@" .. ui.s(r.author) },
                { "stage", ui.s(r.stage), if ui.s(r.stage) == "draft" then "muted" else nil },
                { "branch", string.format("%s → %s", ui.s(r.branch), ui.s(r.base)) },
                { "conflicts", if ui.v(r.conflict) then "merge conflicts" else "none", if ui.v(r.conflict) then "danger" else "success" },
                { "CI", ci, ci_tone(ci) },
                { "reviews", ui.s(r.review_status) },
                { "board", ui.s(r.status) },
                { "milestone", ui.s(r.milestone) },
                { "labels", ui.s(r.labels) },
                { "review run", ui.s(r.review), run_tone(ui.s(r.run)) },
            }),
        }, { ui.len(1), ui.fill() })
    )
end

local function start_form(model): any
    local n = #ui.rows(model)
    return ui.block(
        string.format("Start %d review%s", n, if n == 1 then "" else "s"),
        ui.form("start", {
            ui.field("effort", "effort (empty: the project's default)", "select", { options = EFFORTS }),
            ui.field("model", "model", "text"),
            ui.field("priority", "priority", "select", { options = PRIORITIES }),
            ui.field("profile", "profile", "text"),
            ui.field("agents", "agents (split a large diff)", "text"),
            ui.field("force_over_cap", "start even over the daily cost cap", "check", { value = false }),
        }, "Start", "start")
    )
end

local function milestone_form(r): any
    return ui.block(
        "Milestone of " .. ui.s(r and r.pr),
        ui.form("milestone", {
            ui.field("milestone", "milestone (empty: none)", "text", { value = ui.s(r and r.milestone) }),
        }, "Set", "milestone")
    )
end

local function labels_form(r): any
    return ui.block(
        "Labels of " .. ui.s(r and r.pr) .. " (now: " .. ui.s(r and r.labels) .. ")",
        ui.form("labels", {
            ui.field("add", "add (space separated)", "text"),
            ui.field("remove", "remove (space separated)", "text"),
        }, "Apply", "labels")
    )
end

function M.requests_render(model, state, _surface: string): any
    local wizard = nil
    if state.mode == "start" then
        wizard = start_form(model)
    elseif state.mode == "milestone" then
        wizard = milestone_form(model.focused)
    elseif state.mode == "labels" then
        wizard = labels_form(model.focused)
    end
    return ui.page({
        header = ui.counts(model, REQUEST_RULES),
        main = ui.block(ui.title(model, model.query), ui.tbl(nil, "no review requests", nil, { align = "left" })),
        actions = M.requests_actions(model, state),
        detail = if state.detail then M.request_detail(model.focused) else nil,
        wizard = wizard,
    })
end

local function inspect(_model, state)
    return { state = ui.set(state, { detail = not state.detail }) }
end

function M.requests_keys(_surface: string): any
    return {
        enter = { scope = "item", short = "inspect", help = "show or hide the PR's status", run = inspect },
        v = { scope = "item", short = "inspect", help = "show or hide the PR's status: conflicts, CI checks and reviews", run = inspect },
        esc = ui.esc_key(),
        s = {
            scope = "item",
            short = "review",
            help = "start reviews of the selected (or highlighted) requests",
            run = ui.on_row("request", function(_model, state, _r)
                return ui.open(state, "start", { force_over_cap = false })
            end),
        },
        o = { scope = "item", short = "open", help = "open the PR in the browser", run = open_url("request") },
        m = {
            scope = "item",
            short = "milestone",
            help = "set the PR's milestone",
            run = ui.on_row("request", function(_model, state, r)
                return ui.open(state, "milestone", { milestone = ui.s(r.milestone) })
            end),
        },
        L = {
            scope = "item",
            short = "labels",
            help = "add or remove the PR's labels",
            run = ui.on_row("request", function(_model, state, _r)
                return ui.open(state, "labels", {})
            end),
        },
        J = {
            short = "runs",
            help = "go to the review runs",
            run = function()
                return { open_tab = "review_runs" }
            end,
        },
        y = {
            scope = "item",
            short = "copy branch",
            help = "copy the PR's branch name",
            run = ui.on_row("request", function(_model, _state, r)
                return { copy = ui.s(r.branch) }
            end),
        },
    }
end

-- ---------------------------------------------------------------- runs

function M.run_detail(r): any
    if r == nil then
        return ui.block("Run", ui.nothing("no run selected"))
    end
    local st = ui.s(r.state)
    local cost = ui.v(r.cost)
    local children = {
        ui.text(ui.s(r.title), nil, { bold = true }),
        ui.kv({
            { "pr", ui.s(r.pr) },
            { "author", if ui.empty(r.author) then "" else "@" .. ui.s(r.author) },
            { "state", st, run_tone(st) },
            { "reason", ui.s(r.reason), "danger" },
            { "effort", ui.s(r.effort) },
            { "model", ui.s(r.model) },
            { "priority", ui.s(r.priority) },
            { "guide", ui.s(r.guide) },
            { "verdict", ui.s(r.verdict), if ui.s(r.verdict) == "request_changes" then "warning" else "success" },
            { "comments", ui.s(r.comments) },
            { "cost", if type(cost) == "number" then string.format("$%.2f", cost) else "" },
        }),
    }
    local sizes = { ui.len(1), ui.fill() }
    if not ui.empty(r.summary) then
        table.insert(children, ui.block("summary", ui.md(ui.s(r.summary))))
        table.insert(sizes, ui.len(6))
    end
    return ui.block("Review " .. ui.s(r.short_id), ui.col(children, sizes))
end

-- The draft editor: verdict, summary, and which comments are posted.
function M.draft_editor(r): any
    local comments = ui.v(r.draft_comments) or {}
    local fields = {
        ui.field("verdict", "verdict", "select", { options = VERDICTS, value = ui.s(r.verdict) }),
        ui.field("summary", "summary", "text", { value = ui.s(r.summary) }),
    }
    if #comments > 0 then
        table.insert(fields, ui.field("include", "comments to post", "multi", {
            options = comments,
            value = ui.v(r.included) or {},
        }))
    end
    return ui.block(
        string.format("Draft of %s · %s (%d comments) · P post · d discard", ui.s(r.short_id), ui.s(r.pr), #comments),
        ui.form("draft", fields, "Save draft", "edit_draft"),
        "info"
    )
end

function M.runs_render(model, state, _surface: string): any
    local wizard = nil
    local r = model.focused
    if state.mode == "draft" and r then
        wizard = M.draft_editor(r)
    end
    return ui.page({
        header = ui.counts(model, RUN_RULES),
        main = ui.block(ui.title(model, model.query), ui.tbl(nil, "no review runs", nil, { align = "left" })),
        actions = M.runs_actions(model, state),
        detail = if state.detail then M.run_detail(r) else nil,
        wizard = wizard,
    })
end

local function run_action(help: string, action: string, states: { string }?, short: string?): any
    return {
        scope = "item",
        short = short,
        help = help,
        run = ui.on_row("run", function(model, _state, r)
            if states and #model.selected == 0 then
                local st, ok = ui.s(r.state), false
                for _, s in states do
                    ok = ok or s == st
                end
                if not ok then
                    return { notify = string.format("review %s is %s", ui.s(r.short_id), st) }
                end
            end
            return { action = action }
        end),
    }
end

function M.runs_keys(_surface: string): any
    return {
        enter = {
            scope = "item",
            short = "edit",
            help = "edit the draft of a drafted run, or inspect a run",
            run = ui.on_row("run", function(_model, state, r)
                if ui.s(r.state) == "drafted" and state.mode ~= "draft" then
                    return ui.open(state, "draft", {
                        verdict = ui.s(r.verdict),
                        summary = ui.s(r.summary),
                        include = ui.v(r.included) or {},
                    })
                end
                return { state = ui.set(state, { detail = not state.detail }) }
            end),
        },
        esc = ui.esc_key(),
        P = run_action("post the selected (or highlighted) drafted runs (asks first)", "post", { "drafted" }, "post"),
        c = run_action("cancel the highlighted run", "cancel", { "queued", "running" }, "cancel"),
        D = run_action("delete the run from the list", "delete", { "drafted", "posted", "failed", "cancelled" }, "delete"),
        x = run_action("delete the run from the list", "delete", { "drafted", "posted", "failed", "cancelled" }, "delete"),
        R = run_action("retry the failed or cancelled run (asks first)", "retry", { "failed", "cancelled" }, "retry"),
        d = {
            scope = "item",
            short = "discard",
            help = "in the draft editor: discard the draft and delete the run",
            run = ui.on_row("run", function(_model, state, r)
                local out: any = { action = "delete", rows = { r.id } }
                out.state = ui.close(state).state
                return out
            end),
        },
        v = {
            scope = "item",
            short = "verdict",
            help = "in the draft editor: switch to the next verdict",
            run = ui.on_row("run", function(_model, state, r)
                if state.mode ~= "draft" then
                    return { notify = "enter opens the draft first" }
                end
                local cur = ui.values(state, "draft").verdict or ui.s(r.verdict)
                local next = if cur == "approve" then "request_changes" else "approve"
                return { form = { id = "draft", values = { verdict = next } } }
            end),
        },
        o = { scope = "item", short = "open", help = "open the PR in the browser", run = open_url("run") },
        K = {
            short = "requests",
            help = "go to the review requests",
            run = function()
                return { open_tab = "reviews" }
            end,
        },
    }
end

-- The tab's own actions, above the page.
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

function M.requests_toolbar(): any
    return ui.toolbar({ button("Runs", { open_tab = "review_runs" }) })
end

-- What the highlighted request can do.
function M.requests_actions(model, state): any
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
    return ui.toolbar(items)
end

function M.runs_toolbar(): any
    return ui.toolbar({ button("Requests", { open_tab = "reviews" }) })
end

-- What the highlighted run can do.
function M.runs_actions(model, state): any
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
    return ui.toolbar(items)
end

return M
