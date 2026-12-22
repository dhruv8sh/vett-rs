--!strict
-- The tasks desktop views: layout, detail pane, wizards, keys and toolbar.
-- `gui.luau` call `render(model, state, surface)` and `keys(surface)`.

local ui = require("@ui")

local M = {}

local PRIORITIES = { "urgent", "high", "normal", "low" }
local KINDS = { "dev", "review", "triage", "custom" }
local STATUSES = { "planned", "claimed", "in_progress", "in_review", "done", "blocked", "abandoned" }
local MODES = { "plan", "edit", "auto" }
local EFFORTS = { "", "low", "medium", "high", "max" }

local RULES = {
    { "urgent", "Urgent", "danger" },
    { "blocked", "Blocked", "warning" },
    { "high", "High", "warning" },
    { "stale", "Stale", "muted" },
}

local function status_tone(s: string): string?
    if s == "in_progress" or s == "claimed" then
        return "info"
    elseif s == "in_review" then
        return "warning"
    elseif s == "done" then
        return "success"
    elseif s == "blocked" then
        return "danger"
    elseif s == "abandoned" then
        return "muted"
    end
    return nil
end

local function priority_tone(p: string): string?
    if p == "urgent" then
        return "danger"
    elseif p == "high" then
        return "warning"
    elseif p == "low" then
        return "muted"
    end
    return nil
end

-- The projects a new task can go to: the focused ones, then every project in the rows.
local function projects(model): { string }
    local seen, out = {}, {}
    local function add(p: string?)
        if p and p ~= "" and not seen[p] then
            seen[p] = true
            table.insert(out, p)
        end
    end
    for _, p in model.focus or {} do
        add(p)
    end
    for _, r in model.rows or {} do
        add(ui.s(r.project))
    end
    return out
end

function M.detail(r): any
    if r == nil then
        return ui.block("Task", ui.nothing("no task selected"))
    end
    local wt = ui.s(r.worktree)
    if wt == "" then
        wt = "(none yet: created on launch)"
    end
    local status = ui.s(r.status)
    local lines = {
        { "project", ui.s(r.project) },
        { "task", string.format("%s (%s)", ui.s(r.slug), ui.s(r.name)) },
        { "status", status, status_tone(status) },
        { "kind", string.format("%s · priority %s", ui.s(r.kind), ui.s(r.priority)), priority_tone(ui.s(r.priority)) },
        { "branch", string.format("%s (base %s)", ui.s(r.branch), ui.s(r.base)) },
        { "worktree", wt },
        { "pr", if ui.empty(r.pr) then "" else "#" .. ui.s(r.pr) },
        { "issue", if ui.empty(r.issue) then "" else "#" .. ui.s(r.issue) },
        { "owner", ui.s(r.owner) },
        { "repo", ui.s(r.repo) },
    }
    local children = { ui.kv(lines) }
    local sizes = { ui.fill() }
    if status == "abandoned" then
        table.insert(children, ui.text("abandoned: x deletes it", "muted"))
        table.insert(sizes, ui.len(1))
    end
    if r.prompt then
        table.insert(children, ui.block("prompt", ui.text(r.prompt, nil, { wrap = true })))
        table.insert(sizes, ui.len(5))
    end
    return ui.block("Task: " .. ui.s(r.slug), ui.col(children, sizes))
end

-- The open wizard's form, if any.
function M.wizard(model, state): any
    local mode = state.mode
    local r = model.focused
    if mode == "new_task" then
        return ui.block(
            "New task",
            ui.form("new_task", {
                ui.field("name", "name", "text", { required = true }),
                ui.field("project", "project", "select", { options = projects(model), required = true }),
                ui.field("kind", "kind", "select", { options = KINDS }),
                ui.field("priority", "priority", "select", { options = PRIORITIES, value = "normal" }),
                ui.field("base", "base (empty: default branch, auto: the agent picks)", "text"),
                ui.field("issue", "issue #", "text"),
            }, "Create", "create")
        )
    elseif mode == "launch" and r then
        return ui.block(
            "Launch " .. ui.s(r.slug),
            ui.form("launch", {
                ui.field("prompt", "prompt", "text", { value = r.prompt }),
                ui.field("mode", "mode", "select", { options = MODES, value = "plan" }),
                ui.field("effort", "effort", "select", { options = EFFORTS }),
                ui.field("model", "model", "text"),
                ui.field("mentions", "files (@path, space separated)", "text"),
                ui.field("terminal", "terminal", "text", { value = "default" }),
            }, "Record launch", "launch")
        )
    elseif mode == "delete" and r then
        return ui.block(
            "Delete " .. ui.s(r.slug) .. "?",
            ui.form("delete", {
                ui.field("remove_worktree", "remove its worktree", "check", { value = true }),
                ui.field("delete_branch", "delete its branch too", "check", { value = false }),
                ui.field("force", "force (discard uncommitted work)", "check", { value = false }),
            }, "Delete", "delete"),
            "danger"
        )
    elseif mode == "status" and r then
        return ui.block(
            "Status of " .. ui.s(r.slug),
            ui.form("status", {
                ui.field("status", "status", "select", { options = STATUSES, value = ui.s(r.status) }),
            }, "Set", "status")
        )
    elseif mode == "open_pr" and r then
        return ui.block(
            "Open a pull request for " .. ui.s(r.slug),
            ui.form("open_pr", {
                ui.field("title", "title (empty: the agent drafts it)", "text"),
                ui.field("base", "base", "text", { value = ui.s(r.base) }),
                ui.field("draft", "draft", "check", { value = false }),
                ui.field("milestone", "milestone", "text"),
            }, "Open", "open_pr")
        )
    end
    return nil
end

function M.render(model, state, surface: string): any
    local main = ui.block(
        ui.title(model, if model.query ~= "" then model.query else nil),
        ui.tbl(nil, "no tasks: n creates one", nil, { align = "left" })
    )
    local wizard = M.wizard(model, state)
    return ui.page({
        header = ui.counts(model, RULES),
        main = main,
        actions = M.actions(model, state),
        detail = if state.detail then M.detail(model.focused) else nil,
        wizard = wizard,
    })
end

-- What `l` opens: an agent session in the task's worktree, recorded as launched.
local function launch(r, values): any
    local wt = ui.s(r.worktree)
    local v = values or {}
    local mentions = ui.words(v.mentions)
    local args = {
        terminal = if v.terminal and v.terminal ~= "" then v.terminal else "default",
        mode = if v.mode and v.mode ~= "" then v.mode else nil,
        effort = if v.effort and v.effort ~= "" then v.effort else nil,
        model = if v.model and v.model ~= "" then v.model else nil,
        mentions = if #mentions > 0 then mentions else nil,
    }
    local out: any = { action = "launch", rows = { r.id }, args = args }
    if wt ~= "" then
        local prompt = v.prompt
        if prompt == nil or prompt == "" then
            prompt = r.prompt
        end
        out.launch = {
            kind = "agent",
            path = wt,
            task = ui.s(r.slug),
            prompt = prompt,
            mode = args.mode,
            effort = args.effort,
            model = args.model,
        }
    end
    return out
end

local function needs_worktree(r, f): any
    local wt = ui.s(r.worktree)
    if wt == "" then
        return { notify = ui.s(r.slug) .. " has no worktree yet: l launches it first" }
    end
    return f(wt)
end

function M.keys(_surface: string): any
    return {
        enter = {
            scope = "item",
            short = "inspect",
            help = "show or hide the task's details",
            run = function(_model, state)
                return { state = ui.set(state, { detail = not state.detail }) }
            end,
        },
        esc = ui.esc_key(),
        n = {
            short = "new",
            help = "create a new task",
            run = function(model, state)
                local r = model.focused
                local project = (model.focus or {})[1] or (r and ui.s(r.project)) or ""
                return ui.open(state, "new_task", { project = project, priority = "normal", kind = "dev" })
            end,
        },
        l = {
            scope = "item",
            short = "launch",
            help = "launch claude for the task",
            run = ui.on_row("task", function(_model, state, r)
                local values = if state.mode == "launch" then ui.values(state, "launch") else nil
                local out = launch(r, values)
                if state.mode == "launch" then
                    out.state = ui.close(state).state
                end
                return out
            end),
        },
        L = {
            scope = "item",
            short = "launch with",
            help = "launch with options: prompt, mode, effort and files",
            run = ui.on_row("task", function(_model, state, r)
                return ui.open(state, "launch", { prompt = r.prompt or "", mode = "plan", terminal = "default" })
            end),
        },
        t = {
            scope = "item",
            short = "terminal",
            help = "open a terminal in the task's worktree",
            run = ui.on_row("task", function(_model, _state, r)
                return needs_worktree(r, function(wt)
                    return { launch = { kind = "terminal", path = wt } }
                end)
            end),
        },
        c = {
            scope = "item",
            short = "edit",
            help = "open the task's worktree in the editor",
            run = ui.on_row("task", function(_model, _state, r)
                return needs_worktree(r, function(wt)
                    return { launch = { kind = "editor", path = wt } }
                end)
            end),
        },
        x = {
            scope = "item",
            short = "delete",
            help = "delete the task (asks first)",
            run = ui.on_row("task", function(_model, state, _r)
                return ui.open(state, "delete", { remove_worktree = true, delete_branch = false, force = false })
            end),
        },
        A = {
            scope = "item",
            short = "abandon",
            help = "abandon the task",
            run = ui.on_row("task", function(_model, _state, r)
                return { action = "abandon", rows = { r.id } }
            end),
        },
        ["+"] = ui.action_key("raise the task's priority", "raise", nil, "raise"),
        ["-"] = ui.action_key("lower the task's priority", "lower", nil, "lower"),
        S = {
            scope = "item",
            short = "status",
            help = "set the task's status",
            run = ui.on_row("task", function(_model, state, r)
                return ui.open(state, "status", { status = ui.s(r.status) })
            end),
        },
        p = {
            scope = "item",
            short = "open PR",
            help = "open the task's pull request (the agent drafts it; asks first)",
            run = ui.on_row("task", function(_model, state, r)
                if not ui.empty(r.pr) then
                    return { notify = ui.s(r.slug) .. " already has PR #" .. ui.s(r.pr) }
                end
                return ui.open(state, "open_pr", { base = ui.s(r.base), draft = false })
            end),
        },
        y = {
            scope = "item",
            short = "copy branch",
            help = "copy the task's branch name",
            run = ui.on_row("task", function(_model, _state, r)
                return { copy = ui.s(r.branch) }
            end),
        },
    }
end

-- The tab's own actions, above the page.
function M.toolbar(): any
    return ui.toolbar({
        { type = "button", variant = "primary", label = "New task", effect = { state = { mode = "new_task", detail = false } } },
    })
end

-- What the highlighted task can do.
function M.actions(model, state): any
    local r = model.focused
    local buttons: { any } = {}
    if r then
        local wt = ui.s(r.worktree)
        if wt ~= "" then
            table.insert(buttons, {
                type = "button",
                label = "Launch",
                effect = {
                    action = "launch",
                    rows = { r.id },
                    args = { terminal = "default" },
                    launch = { kind = "agent", path = wt, task = ui.s(r.slug), prompt = r.prompt },
                },
            })
            table.insert(buttons, { type = "button", label = "Terminal", effect = { launch = { kind = "terminal", path = wt } } })
            table.insert(buttons, { type = "button", label = "Editor", effect = { launch = { kind = "editor", path = wt } } })
        end
        table.insert(buttons, { type = "button", label = "Raise", effect = { action = "raise", rows = { r.id } } })
        table.insert(buttons, { type = "button", label = "Lower", effect = { action = "lower", rows = { r.id } } })
        table.insert(buttons, { type = "button", label = "Abandon", effect = { action = "abandon", rows = { r.id } } })
        table.insert(buttons, { type = "button", label = "Delete…", effect = ui.open(state, "delete", { remove_worktree = true, delete_branch = false, force = false }) })
    end
    return ui.toolbar(buttons)
end

return M
