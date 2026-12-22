--!strict
-- The dashboard desktop views: layout, detail pane, wizards, keys and toolbar.
-- side panel (activity, queue, cost), the project detail and forms as modals, and keys.

local ui = require("@ui")

local M = {}

local PRIORITIES = { "normal", "urgent", "high", "low" }
local PAGES = 3

local function n(v: any): number
    local x = ui.v(v)
    return if type(x) == "number" then x else 0
end

local function money(v: any): string
    return string.format("$%.2f", n(v))
end

local function age(at: any): string
    local s = ui.s(at)
    if s == "" then
        return "never"
    end
    local ok, out = pcall(function()
        return vett.view.format_age({ at = s })
    end)
    return if ok then out else s
end

local function plural(k: number, one: string, many: string?): string
    return string.format("%d %s", k, if k == 1 then one else (many or one .. "s"))
end

-- ── cards ───────────────────────────────────────────────────────────────────

local function cards(model): { any }
    local x = model.extras or {}
    local t = x.totals or {}
    local c = x.cost
    local gh = x.github
    local focus = model.focus or {}
    local out = {
        ui.card("Projects", {
            value = tostring(t.projects or model.shown or 0),
            subtitle = if #focus > 0 then "focus: " .. table.concat(focus, ", ") else "all shown",
        }),
        ui.card("Tasks", {
            value = tostring(t.tasks or 0),
            subtitle = string.format("%d doing · %d review · %d blocked", t.in_progress or 0, t.in_review or 0, t.blocked or 0),
            tone = if (t.blocked or 0) > 0 then "warning" else nil,
        }),
        ui.card("Builds", {
            value = tostring(t.builds or 0),
            subtitle = if (t.builds or 0) > 0 then plural(#(x.builds or {}), "in the queue", "in the queue") else "queue empty",
            tone = if (t.builds or 0) > 0 then "info" else nil,
        }),
        ui.card("Reviews", {
            value = tostring(t.reviews_running or 0),
            subtitle = string.format("%d queued · %d drafts", t.reviews_queued or 0, t.drafts or 0),
            tone = if (t.drafts or 0) > 0 then "info" else nil,
        }),
        ui.card("Cost today", {
            value = money(if c then c.today else t.cost_today),
            subtitle = if c and c.cap
                then string.format("week %s · cap %s", money(c.week), money(c.cap))
                else "week " .. money(if c then c.week else t.cost_week),
            tone = if c and (c.level == "over" or c.level == "danger") then "danger" elseif c and c.level == "warn" then "warning" else nil,
        }),
        ui.card("GitHub", {
            value = if gh then string.format("%d", gh.remaining) else "?",
            subtitle = if gh then string.format("of %d requests left", gh.limit) else "budget unknown",
            tone = if gh and gh.low then "danger" else nil,
        }),
    }
    return out
end

-- ── side panel ──────────────────────────────────────────────────────────────

local function activity(model): any
    local items = {}
    for _, e in (model.extras or {}).events or {} do
        local where = if e.project then "  " .. e.project else ""
        table.insert(items, {
            text = string.format("%-8s %s%s", age(e.at), e.kind, where),
            tone = if string.find(e.kind, "failed") then "danger"
                elseif string.find(e.kind, "merged") or string.find(e.kind, "posted") then "success"
                else nil,
        })
    end
    if #items == 0 then
        return ui.nothing("no activity yet")
    end
    return ui.list(items)
end

local function queue(model): any
    local x = model.extras or {}
    local items = {}
    for _, b in x.builds or {} do
        table.insert(items, {
            text = string.format("build %s  %s  %s", b.id, b.project, b.command),
            badge = b.state,
            tone = if b.state == "running" then "info" else "muted",
        })
    end
    for _, r in x.reviews or {} do
        table.insert(items, {
            text = string.format("review #%d  %s  %s", r.number, r.project, r.title),
            badge = r.state,
            tone = if r.state == "drafted" then "success" elseif r.state == "running" then "info" else "muted",
        })
    end
    if #items == 0 then
        return ui.nothing("nothing queued: builds and reviews show here")
    end
    return ui.list(items)
end

local function cost(model): any
    local c = (model.extras or {}).cost
    if c == nil or #(c.daily or {}) == 0 then
        return ui.nothing("no agent cost recorded yet")
    end
    local top = 0
    for _, d in c.daily do
        top = math.max(top, d.cost)
    end
    local bars = {}
    for _, d in c.daily do
        table.insert(bars, {
            type = "progress",
            value = if top > 0 then d.cost / top else 0,
            label = string.format("%s  %s", string.sub(d.day, 6), money(d.cost)),
        })
    end
    local lines = {
        ui.kv({
            { "today", money(c.today) },
            { "this week", money(c.week) },
            { "cap", if c.cap then string.format("%s (%s spent)", money(c.cap), money(c.spent)) else "none" },
        }),
    }
    for _, b in bars do
        table.insert(lines, b)
    end
    return ui.col(lines)
end

local function side(model, state): any
    local x = model.extras or {}
    return ui.paged({
        { title = "Activity", build = function() return activity(model) end },
        {
            title = "Queue",
            badge = tostring(#(x.builds or {}) + #(x.reviews or {})),
            build = function() return queue(model) end,
        },
        { title = "Cost", build = function() return cost(model) end },
    }, "page", state)
end

-- ── detail and forms ────────────────────────────────────────────────────────

function M.detail(model): any
    local r = model.focused
    if r == nil then
        return ui.nothing("no project selected")
    end
    local mine = {}
    for _, e in (model.extras or {}).events or {} do
        if e.project == ui.s(r.project) then
            table.insert(mine, { text = string.format("%-8s %s", age(e.at), e.kind) })
        end
    end
    return ui.col({
        ui.kv({
            { "repo", ui.s(r.repo) },
            { "root", ui.s(r.root) },
            { "branch", ui.s(r.branch) },
            { "state", ui.s(r.health), if ui.s(r.health) == "attention" then "danger" elseif ui.s(r.health) == "busy" then "warning" else nil },
            {
                "tasks",
                string.format("%d active: %d planned · %d doing · %d in review · %d blocked",
                    n(r.tasks), n(r.planned), n(r.in_progress), n(r.in_review), n(r.blocked)),
                if n(r.blocked) > 0 then "warning" else nil,
            },
            { "builds", plural(n(r.builds), "running or queued", "running or queued") },
            { "reviews", string.format("%d running · %d queued · %d drafts", n(r.reviews_running), n(r.reviews_queued), n(r.drafts)) },
            { "cost", string.format("%s today · %s this week", money(r.cost_today), money(r.cost_week)) },
            { "active", age(r.last_activity) },
        }),
        ui.block("Recent", if #mine > 0 then ui.list(mine) else ui.nothing("no recent events")),
    }, { ui.fill(2), ui.fill(1) })
end

local function task_form(model): any
    return ui.form("new_task", {
        ui.field("name", "name", "text", { required = true }),
        ui.field("priority", "priority", "select", { options = PRIORITIES, value = "normal" }),
        ui.field("base", "base (empty: default branch, auto: the agent picks)", "text"),
        ui.field("issue", "issue #", "text"),
    }, "Create task", "task")
end

local function add_form(): any
    return ui.form("add_project", {
        ui.field("path", "path to a git repository", "text", { required = true }),
    }, "Add project", "add")
end

local function welcome(state): any
    local text = ui.md(table.concat({
        "## Welcome to vett",
        "",
        "No projects are registered yet. A project is a git repository vett watches:",
        "its pull requests, tasks, builds, reviews and agent cost show here.",
        "",
        "Press **A** to add one, or run `vett project add <path>`.",
    }, "\n"))
    if state.mode == "add_project" then
        return ui.col({ text, ui.block("Add a project", add_form()) }, { ui.fill(1), ui.len(6) })
    end
    return text
end

-- ── page ────────────────────────────────────────────────────────────────────

function M.render(model, state, surface: string, toolbar: any?): any
    local body
    if (model.total or 0) == 0 and (model.query or "") == "" then
        body = ui.block("Dashboard", welcome(state))
    else
        local main = ui.block(ui.title(model), ui.tbl(nil, "no project matches the query", nil, { align = "left" }))
        main = ui.with_actions(main, M.actions(model, state), true)
        body = ui.split("h", if surface == "gui" then 0.64 else 0.6, main, ui.block(nil, side(model, state)))
        body = ui.dashboard(cards(model), body, {
            columns = if surface == "gui" then 6 else 3,
            -- Two rows of 4-line cards and the gap between them.
            height = if surface == "gui" then 5 else 9,
        })
        local r = model.focused
        if state.mode == "new_task" and r then
            body = ui.modal(body, task_form(model), "New task in " .. ui.s(r.project))
        elseif state.mode == "add_project" then
            body = ui.modal(body, add_form(), "Add a project")
        elseif state.detail and r then
            body = ui.modal(body, M.detail(model), "Project: " .. ui.s(r.project))
        end
    end
    local children, sizes = {}, {}
    if toolbar then
        table.insert(children, toolbar)
        table.insert(sizes, ui.len(if surface == "gui" then 2 else 1))
    end
    table.insert(children, body)
    table.insert(sizes, ui.fill(1))
    table.insert(children, ui.hints())
    table.insert(sizes, ui.len(1))
    return ui.col(children, sizes)
end

-- ── keys ────────────────────────────────────────────────────────────────────

local function at_root(kind: string)
    return ui.on_row("project", function(_m, _s, r)
        if ui.s(r.root) == "" then
            return { notify = "no root known for " .. ui.s(r.project) }
        end
        return { launch = { kind = kind, path = ui.s(r.root) } }
    end)
end

local function open_repo(model, _state): any
    local r = model.focused
    local uri = if r then ui.uri(r.url) else nil
    if uri == nil then
        return { notify = "this project has no GitHub repository" }
    end
    return { open_url = uri }
end

local function page(delta: number)
    return function(_model, state)
        if state.mode or state.detail then
            return { pass = true }
        end
        local now = state.page or 1
        local next = ((now - 1 + delta) % PAGES) + 1
        return { state = ui.set(state, { page = next }) }
    end
end

function M.keys(_surface: string): any
    return {
        enter = {
            scope = "item",
            short = "details",
            help = "show the project's details and recent events",
            run = function(model, state)
                if model.focused == nil then
                    return { pass = true }
                end
                return { state = ui.set(state, { detail = not state.detail }) }
            end,
        },
        esc = {
            short = "close",
            help = "close the open form or details, or clear the selection",
            run = function(_model, state)
                if state.mode or state.detail then
                    return ui.close(state)
                end
                return { pass = true }
            end,
        },
        n = {
            scope = "item",
            short = "new task",
            help = "create a task in the highlighted project",
            run = ui.on_row("project", function(_m, state, _r)
                return ui.open(state, "new_task", { priority = "normal" })
            end),
        },
        A = {
            short = "add",
            help = "register another git repository as a project",
            run = function(_model, state)
                return ui.open(state, "add_project", {})
            end,
        },
        D = {
            scope = "item",
            short = "remove",
            help = "remove the highlighted project from vett (asks first; nothing is deleted on disk)",
            run = ui.on_row("project", function(_m, _s, r)
                return { action = "remove", rows = { r.id } }
            end),
        },
        S = {
            scope = "item",
            short = "sync",
            help = "move the project's tasks along as their pull requests open, merge or close",
            run = ui.on_row("project", function(_m, _s, r)
                return { action = "sync", rows = { r.id } }
            end),
        },
        t = { scope = "item", short = "terminal", help = "open a terminal in the project's root", run = at_root("terminal") },
        c = { scope = "item", short = "editor", help = "open the project's root in the editor", run = at_root("editor") },
        o = { scope = "item", short = "repo", help = "open the project's GitHub repository in the browser", run = open_repo },
        r = {
            short = "refresh",
            help = "reload every number now instead of waiting for the next update",
            run = function()
                return { refresh = true }
            end,
        },
        ["]"] = { short = "next panel", help = "show the next side panel (activity, queue, cost)", run = page(1) },
        ["["] = { short = "prev panel", help = "show the previous side panel", run = page(-1) },
    }
end

-- Closes the form whose action succeeded; says what went wrong otherwise.
function M.on_result(_model, state, result): any
    if result.dry_run then
        return nil
    end
    if result.ok then
        if result.action == "task" then
            return { state = ui.set(state, nil, { "mode" }), notify = "task created", refresh = true }
        elseif result.action == "add" then
            return { state = ui.set(state, nil, { "mode" }), notify = "project added", refresh = true }
        elseif result.action == "sync" then
            return { notify = "tasks synced", refresh = true }
        end
        return nil
    end
    return { notify = string.format("%s failed: %s", result.action, tostring(result.error)) }
end

-- The tab's own actions, above the page.
function M.toolbar(_model, state): any
    return ui.toolbar({
        { type = "button", label = "Add project", effect = ui.open(state, "add_project", {}) },
        { type = "button", label = "Refresh", effect = { refresh = true } },
    })
end

-- What the highlighted project can do.
function M.actions(model, state): any
    local r = model.focused
    if r == nil then
        return nil
    end
    local items: { any } = {
        { type = "button", variant = "primary", label = "New task", effect = ui.open(state, "new_task", { priority = "normal" }) },
    }
    if ui.s(r.root) ~= "" then
        table.insert(items, { type = "button", label = "Terminal", effect = { launch = { kind = "terminal", path = ui.s(r.root) } } })
        table.insert(items, { type = "button", label = "Editor", effect = { launch = { kind = "editor", path = ui.s(r.root) } } })
    end
    table.insert(items, { type = "button", label = "Sync tasks", effect = { action = "sync", rows = { r.id } } })
    local uri = ui.uri(r.url)
    if uri then
        table.insert(items, { type = "link", text = "Repository", url = uri })
    end
    table.insert(items, { type = "button", label = "Remove…", effect = { action = "remove", rows = { r.id } } })
    return ui.toolbar(items)
end

return M
