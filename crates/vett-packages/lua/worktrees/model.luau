--!strict
-- Every worktree of the registered projects: its branch, task, agents, disk use, local
-- changes and whether it can go.

local M = {}

local function count(list: { any }?): number
    return if list then #list else 0
end

-- The status column: the removal suggestion, else local changes, unpushed commits, the
-- task's status and its pull request, most important first.
local function status_text(w): string
    if w.suggestion == "removable" then
        return "✓ " .. (w.suggestion_reason or "removable")
    end
    if w.missing then
        return ""
    end
    local parts = {}
    if w.dirty == true then
        table.insert(parts, "● dirty")
    elseif w.dirty == nil then
        table.insert(parts, "? changes unknown")
    end
    if w.unpushed and w.unpushed > 0 then
        table.insert(parts, string.format("↑%d unpushed", w.unpushed))
    end
    if w.task_status then
        table.insert(parts, w.task_status)
    end
    if w.pr_number then
        table.insert(parts, string.format("PR #%d %s", w.pr_number, w.pr_state or ""))
    end
    return table.concat(parts, " · ")
end

local function sizes(): { [string]: any }
    -- Walking every directory can fail on one worktree: rows still show without sizes.
    local ok, usage = pcall(vett.worktree.disk_usage, {})
    local by = {}
    if ok then
        for _, u in usage.items do
            by[u.path] = u
        end
    end
    return by
end

local function source(_ctx)
    local by_path = sizes()
    local rows = {}
    for _, w in vett.worktree.map({}).items do
        local size = by_path[w.path]
        local agents = count(w.agents)
        table.insert(rows, {
            path = w.path,
            project = w.project,
            branch = w.branch or ("detached " .. string.sub(w.head, 1, 8)),
            head = w.head,
            detached = w.detached,
            kind = if w.missing then w.kind .. " (gone)" else w.kind,
            task = w.task,
            task_status = w.task_status,
            dirty = w.dirty,
            missing = w.missing,
            agents = agents,
            idle = agents == 0,
            removable = w.suggestion == "removable",
            reason = w.suggestion_reason,
            pr = w.pr_number,
            pr_state = w.pr_state,
            unpushed = w.unpushed or 0,
            size = if size then size.total_bytes else nil,
            build_size = if size then size.build_bytes else nil,
            status = status_text(w),
        })
    end
    return rows
end

local function paths(ctx): { string }
    local out = {}
    for _, r in ctx.rows do
        table.insert(out, r.path)
    end
    return out
end

M.tabs = {
    worktrees = {
        title = "Worktrees",
        icon = "tree",
        shortcut = "w",
        position = 70,
        key = "path",
        fields = {
            { key = "project", kind = "text", text = true },
            { key = "path", kind = "text", text = true },
            { key = "branch", kind = "text", text = true },
            { key = "head", kind = "text", sortable = false },
            { key = "detached", kind = "bool" },
            { key = "kind", kind = "text" },
            { key = "task", kind = "text", text = true },
            { key = "task_status", kind = "text" },
            { key = "dirty", kind = "bool" },
            { key = "missing", kind = "bool" },
            { key = "agents", kind = "number" },
            { key = "idle", kind = "bool" },
            { key = "removable", kind = "bool" },
            { key = "reason", kind = "text" },
            { key = "pr", kind = "number" },
            { key = "pr_state", kind = "text" },
            { key = "unpushed", kind = "number" },
            { key = "size", kind = "number" },
            { key = "build_size", kind = "number" },
            { key = "status", kind = "text", sortable = false },
        },
        columns = {
            { key = "project", title = "project" },
            { key = "path", title = "path" },
            { key = "branch", title = "branch" },
            { key = "kind", title = "kind", width = 12 },
            { key = "size", title = "size", width = 8 },
            { key = "agents", title = "agents", width = 6 },
            { key = "status", title = "status" },
        },
        rules = {
            { name = "missing", label = "Gone", tone = "danger", when = "is:missing" },
            { name = "removable", label = "Removable", tone = "success", when = "is:removable" },
            { name = "dirty", label = "Dirty", tone = "warning", when = "is:dirty" },
            { name = "unpushed", label = "Unpushed", tone = "warning", when = "unpushed:>0" },
        },
        source = source,
        actions = {
            remove = {
                label = "Remove",
                key = "x",
                rows = "many",
                run = function(ctx)
                    local a = ctx.args or {}
                    return vett.worktree.prune({
                        only = paths(ctx),
                        force = a.force,
                        delete_branch = a.delete_branch,
                    })
                end,
            },
            prune = {
                label = "Prune idle",
                key = "P",
                rows = "any",
                run = function(ctx)
                    local a = ctx.args or {}
                    return vett.worktree.prune({ only = a.only, delete_branch = a.delete_branch })
                end,
            },
            prune_suggested = {
                label = "Remove suggested",
                key = "S",
                rows = "any",
                run = function(ctx)
                    local a = ctx.args or {}
                    return vett.worktree.prune({
                        suggested = true,
                        only = a.only,
                        delete_branch = a.delete_branch,
                    })
                end,
            },
        },
        refresh_on = { "worktree.*", "task.*" },
        -- Local changes and unpushed commits have no events.
        refresh_every = "2m",
    },
}

return M
