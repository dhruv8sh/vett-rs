--!strict
-- The worktrees desktop views: layout, detail pane, wizards, keys and toolbar.

local ui = require("@ui")

local M = {}

local RULES = {
    { "missing", "Gone", "danger" },
    { "removable", "Removable", "success" },
    { "dirty", "Dirty", "warning" },
    { "unpushed", "Unpushed", "warning" },
}

local IDLE = "is:idle"

local function bytes(n: any): string
    local v = ui.v(n)
    if type(v) ~= "number" then
        return ""
    end
    local units = { "B", "K", "M", "G", "T" }
    local i = 1
    while v >= 1024 and i < #units do
        v /= 1024
        i += 1
    end
    return if i == 1 then string.format("%d%s", v, units[i]) else string.format("%.1f%s", v, units[i])
end

local function state_text(r): (string, string?)
    if ui.v(r.missing) then
        return "gone", "danger"
    end
    local d = ui.v(r.dirty)
    if d == true then
        return "dirty", "warning"
    elseif d == false then
        return "clean", "success"
    end
    return "changes unknown", "muted"
end

function M.detail(r): any
    if r == nil then
        return ui.block("Worktree", ui.nothing("no worktree selected"))
    end
    local st, tone = state_text(r)
    local kind = ui.s(r.kind)
    if not ui.empty(r.task) then
        kind = string.format("%s (task %s)", kind, ui.s(r.task))
    end
    local agents = ui.v(r.agents) or 0
    local pr = ""
    if not ui.empty(r.pr) then
        pr = string.format("PR #%s %s", ui.s(r.pr), ui.s(r.pr_state))
    end
    local pairs = {
        { "project", ui.s(r.project) },
        { "path", ui.s(r.path) },
        { "branch", ui.s(r.branch) },
        { "kind", kind },
        { "state", st, tone },
        { "agents", if agents == 0 then "none" else tostring(agents), if agents > 0 then "info" else nil },
        { "unpushed", if (ui.v(r.unpushed) or 0) > 0 then ui.s(r.unpushed) .. " commits" else "", "warning" },
        { "pr", pr },
        { "size", bytes(r.size) },
        { "build", bytes(r.build_size) },
        { "status", ui.s(r.status) },
    }
    local children = { ui.kv(pairs) }
    local sizes = { ui.fill() }
    if ui.v(r.removable) then
        table.insert(children, ui.text("✓ Suggested for removal: " .. ui.s(r.reason), "success"))
        table.insert(sizes, ui.len(1))
    end
    return ui.block("Worktree: " .. ui.s(r.project), ui.col(children, sizes))
end

function M.wizard(model, state): any
    local r = model.focused
    if state.mode == "remove" and r then
        local n = #(model.selected or {})
        local title = if n > 1
            then string.format("Remove %d worktrees?", n)
            elseif ui.v(r.missing) then "Clean up " .. ui.s(r.path) .. "?"
            else "Remove " .. ui.s(r.path) .. "?"
        return ui.block(
            title,
            ui.form("remove", {
                ui.field("delete_branch", "delete the branch too", "check", { value = false }),
                ui.field("force", "force (discard local changes)", "check", { value = false }),
            }, "Remove", "remove"),
            "danger"
        )
    elseif state.mode == "prune" then
        return ui.block(
            "Remove idle non-task and finished-task worktrees?",
            ui.form("prune", {
                ui.field("delete_branch", "delete their branches too", "check", { value = false }),
            }, "Remove", "prune"),
            "warning"
        )
    elseif state.mode == "prune_suggested" then
        return ui.block(
            string.format("Remove the %d suggested worktrees (clean, pushed, merged, idle)?", (model.rule_counts or {}).removable or 0),
            ui.form("prune_suggested", {
                ui.field("delete_branch", "delete their branches too", "check", { value = false }),
            }, "Remove", "prune_suggested"),
            "warning"
        )
    end
    return nil
end

function M.render(model, state, surface: string): any
    local extra = {}
    if model.query ~= "" then
        table.insert(extra, if model.query == IDLE then "idle only" else model.query)
    end
    local removable = (model.rule_counts or {}).removable or 0
    if removable > 0 then
        table.insert(extra, string.format("%d removable", removable))
    end
    return ui.page({
        header = ui.counts(model, RULES),
        main = ui.block(ui.title(model, table.concat(extra, " · ")), ui.tbl(nil, "no worktrees", nil, { align = "left" })),
        actions = M.actions(model, state),
        detail = if state.detail then M.detail(model.focused) else nil,
        wizard = M.wizard(model, state),
    })
end

local function present(f)
    return ui.on_row("worktree", function(model, state, r)
        if ui.v(r.missing) then
            return { notify = "the worktree is missing: " .. ui.s(r.path) }
        end
        return f(model, state, r)
    end)
end

function M.keys(_surface: string): any
    return {
        enter = {
            scope = "item",
            short = "inspect",
            help = "show or hide the worktree's details",
            run = function(_model, state)
                return { state = ui.set(state, { detail = not state.detail }) }
            end,
        },
        esc = ui.esc_key(),
        t = {
            scope = "item",
            short = "terminal",
            help = "open a terminal in the worktree",
            run = present(function(_m, _s, r)
                return { launch = { kind = "terminal", path = ui.s(r.path) } }
            end),
        },
        c = {
            scope = "item",
            short = "edit",
            help = "open the worktree in the editor",
            run = present(function(_m, _s, r)
                return { launch = { kind = "editor", path = ui.s(r.path) } }
            end),
        },
        l = {
            scope = "item",
            short = "agent",
            help = "launch an agent in the worktree (asks if one already runs)",
            run = present(function(_m, state, r)
                local path = ui.s(r.path)
                if (ui.v(r.agents) or 0) > 0 and state.confirm_launch ~= path then
                    return {
                        state = ui.set(state, { confirm_launch = path }),
                        notify = "an agent already runs in " .. path .. ": l again launches another",
                    }
                end
                local l: any = { kind = "agent", path = path }
                if not ui.empty(r.task) then
                    l.task = ui.s(r.task)
                end
                return { launch = l, state = ui.set(state, nil, { "confirm_launch" }) }
            end),
        },
        x = {
            scope = "item",
            short = "remove",
            help = "remove the worktree (asks first; branches kept)",
            run = ui.on_row("worktree", function(_m, state, _r)
                return ui.open(state, "remove", { delete_branch = false, force = false })
            end),
        },
        P = {
            short = "prune",
            help = "remove idle non-task and finished-task worktrees (asks first)",
            run = function(_m, state)
                return ui.open(state, "prune", { delete_branch = false })
            end,
        },
        S = {
            short = "clean up",
            help = "remove the suggested worktrees (asks first)",
            run = function(_m, state)
                return ui.open(state, "prune_suggested", { delete_branch = false })
            end,
        },
        i = {
            short = "idle",
            help = "show only the worktrees without an agent",
            run = function(model, _state)
                return { query = if model.query == IDLE then "" else IDLE }
            end,
        },
        y = {
            scope = "item",
            short = "copy path",
            help = "copy the worktree's path",
            run = ui.on_row("worktree", function(_m, _s, r)
                return { copy = ui.s(r.path) }
            end),
        },
    }
end

-- The tab's own actions, above the page.
function M.toolbar(model, state): any
    return ui.toolbar({
        { type = "button", label = if model.query == IDLE then "Show all" else "Idle only", effect = { query = if model.query == IDLE then "" else IDLE } },
        { type = "button", label = "Prune idle…", effect = ui.open(state, "prune", { delete_branch = false }) },
        { type = "button", label = "Remove suggested…", effect = ui.open(state, "prune_suggested", { delete_branch = false }) },
    })
end

-- What the highlighted worktree can do.
function M.actions(model, state): any
    local r = model.focused
    local buttons: { any } = {}
    if r and not ui.v(r.missing) then
        local path = ui.s(r.path)
        table.insert(buttons, { type = "button", variant = "primary", label = "Launch agent", effect = { launch = { kind = "agent", path = path } } })
        table.insert(buttons, { type = "button", label = "Terminal", effect = { launch = { kind = "terminal", path = path } } })
        table.insert(buttons, { type = "button", label = "Editor", effect = { launch = { kind = "editor", path = path } } })
    end
    if r then
        table.insert(buttons, { type = "button", label = "Remove…", effect = ui.open(state, "remove", { delete_branch = false, force = false }) })
    end
    return ui.toolbar(buttons)
end

return M
