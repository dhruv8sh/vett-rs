--!strict
-- The dashboard: each registered project with its active tasks, builds and review runs,
-- and its agent cost today.

local M = {}

local function tally(counts, project: string?, key: string)
    if project == nil then
        return
    end
    local c = counts[project]
    if c == nil then
        c = {}
        counts[project] = c
    end
    c[key] = (c[key] or 0) + 1
end

local function source(_ctx)
    local counts = {}
    for _, t in vett.task.list({}) do
        if t.status ~= "done" and t.status ~= "abandoned" then
            tally(counts, t.project, "tasks")
        end
    end
    -- Active builds only (queued or running).
    for _, b in vett.build.list({}) do
        tally(counts, b.project, "builds")
    end
    for _, r in vett.review.list({ limit = 200 }) do
        if r.state == "queued" or r.state == "running" or r.state == "drafted" then
            tally(counts, r.project, r.state)
        end
    end
    local rows = {}
    for _, p in vett.project.list() do
        local c = counts[p.name] or {}
        local cost = vett.cost.summary({ project = p.name })
        table.insert(rows, {
            id = p.id,
            project = p.name,
            repo = p.repo,
            root = p.root,
            branch = p.default_branch,
            registered = p.registered_at,
            tasks = c.tasks or 0,
            builds = c.builds or 0,
            reviews_queued = c.queued or 0,
            reviews_running = c.running or 0,
            drafts = c.drafted or 0,
            cost_today = cost.today_total.cost_usd,
            cost_week = cost.week_total.cost_usd,
        })
    end
    table.sort(rows, function(a, b)
        return a.project < b.project
    end)
    return rows
end

M.tabs = {
    dashboard = {
        title = "Dashboard",
        icon = "home",
        shortcut = "d",
        position = 10,
        key = "id",
        fields = {
            { key = "project", kind = "text", text = true },
            { key = "repo", kind = "text", text = true },
            { key = "root", kind = "text", sortable = false },
            { key = "branch", kind = "text" },
            { key = "registered", kind = "time" },
            { key = "tasks", kind = "number" },
            { key = "builds", kind = "number" },
            { key = "reviews_queued", kind = "number" },
            { key = "reviews_running", kind = "number" },
            { key = "drafts", kind = "number" },
            { key = "cost_today", kind = "number" },
            { key = "cost_week", kind = "number" },
        },
        columns = {
            { key = "project", title = "repo / project" },
            { key = "repo", title = "repo" },
            { key = "tasks", title = "tasks", width = 6 },
            { key = "builds", title = "builds", width = 6 },
            { key = "reviews_running", title = "reviewing", width = 9 },
            { key = "drafts", title = "drafts", width = 6 },
            { key = "cost_today", title = "today $", width = 8 },
        },
        rules = {
            { name = "drafts", label = "Drafts to post", tone = "info", when = "drafts:>0" },
            { name = "busy", label = "Busy", tone = "warning", when = "builds:>0 OR reviews_running:>0" },
        },
        source = source,
        actions = {
            task = {
                label = "New task",
                key = "n",
                rows = "one",
                run = function(ctx)
                    local a, r = {}, ctx.rows[1]
                    for k, v in ctx.args or {} do
                        if v ~= "" then
                            a[k] = v
                        end
                    end
                    if type(a.issue) == "string" then
                        a.issue = tonumber((string.gsub(a.issue, "^#", "")))
                    end
                    return vett.task.create({
                        name = a.name,
                        project = r.project,
                        base = a.base,
                        priority = a.priority,
                        issue = a.issue,
                    })
                end,
            },
            remove = {
                label = "Remove project",
                key = "D",
                rows = "one",
                confirm = "always",
                run = function(ctx)
                    return vett.project.remove({ project = ctx.rows[1].project })
                end,
            },
        },
        refresh_on = { "project.*", "task.*", "build.*", "review.*", "cost.*" },
    },
}

M.commands = {
    -- `vett run register_project '{"path":"/abs/path/to/repo"}'`.
    register_project = {
        run = function(args)
            return vett.project.register({ path = (args or {}).path })
        end,
    },
    remove_project = {
        run = function(args)
            return vett.project.remove({ project = (args or {}).project })
        end,
    },
}

return M
