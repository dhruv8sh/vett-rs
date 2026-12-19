--!strict
-- The pull-requests views' shared logic: layout, detail pane, wizards and keys.

local ui = require("./ui")

local M = {}

local RULES = {
    { "ci_failing", "CI failing", "danger" },
    { "conflict", "Conflict", "danger" },
    { "changes_requested", "Changes requested", "warning" },
    { "unresolved", "Unresolved threads", "info" },
    { "stale", "Stale", "muted" },
}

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
                    { "author", ui.s(r.author) },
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
    local keys = if surface == "gui" then "" else "[ ] or 1-3 pages · "
    return ui.block(
        "PR " .. M.ref(r),
        ui.col({
            ui.paged(pages, "page", state or {}),
            ui.text(keys .. "o open · s review · l task · M merge · d draft/ready · m milestone · L labels · I issue", "muted"),
        }, { ui.fill(), ui.len(2) })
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
        main = ui.block(ui.title(model, if model.query ~= "" then model.query else nil), ui.tbl(nil, "no open pull requests of yours")),
        detail = if state.detail then M.detail(model.focused, state, surface) else nil,
        wizard = M.wizard(model, state),
        wizard_height = if surface == "gui" then 16 else 9,
    })
end

local function opener(mode: string, prefill: (any) -> any)
    return ui.on_row("pull request", function(_model, state, r)
        return ui.open(state, mode, prefill(r))
    end)
end

function M.keys(surface: string): any
    local inspect = {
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
            short = "open",
            help = "open the PR in the browser",
            run = ui.on_row("pull request", function(_m, _s, r)
                return { open_url = ui.s(r.url) }
            end),
        },
        y = {
            short = "copy url",
            help = "copy the PR's URL to the clipboard",
            run = ui.on_row("pull request", function(_m, _s, r)
                return { copy = ui.s(r.url) }
            end),
        },
        s = { short = "review", help = "start an agent review of the selected PRs", run = opener("review", function(_r) return { effort = "medium", priority = "normal" } end) },
        l = {
            short = "task",
            help = "create a task on the PR's branch, to launch from Tasks",
            run = ui.on_row("pull request", function(_m, _s, r)
                return { action = "task", rows = { r.id }, notify = "creating a task for " .. M.ref(r) .. "; launch it from Tasks" }
            end),
        },
        M = { short = "merge", help = "merge the PR (asks first)", run = opener("merge", function(_r) return { method = "squash" } end) },
        d = ui.action_key("mark the PR as draft, or as ready for review", "draft", nil, "draft"),
        m = { short = "milestone", help = "set the PR's milestone", run = opener("milestone", function(r) return { milestone = ui.s(r.milestone) } end) },
        L = { short = "labels", help = "add or remove the PR's labels", run = opener("labels", function(_r) return {} end) },
        I = { short = "issue", help = "open a new issue in the PR's repository", run = opener("issue", function(r) return { milestone = ui.s(r.milestone) } end) },
    }
    -- The TUI pages the detail with keys; the GUI's page titles are clickable.
    if surface == "tui" then
        for k, v in ui.page_keys(#M.PAGES, "page", function(state) return state.detail == true end) do
            keys[k] = v
        end
    end
    return keys
end

return M
