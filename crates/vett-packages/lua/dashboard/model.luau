--!strict
-- The dashboard model: one row per registered project with its work in flight, and a
-- `summary` with what is not per project (totals, cost by day, the build and review queues,
-- recent activity, the GitHub budget, the daemon).

local M = {}

local ACTIVE_TASK = { planned = true, claimed = true, in_progress = true, in_review = true, blocked = true }

local function bump(counts, project: string?, key: string)
    if project == nil or project == "" then
        return
    end
    local c = counts[project]
    if c == nil then
        c = {}
        counts[project] = c
    end
    c[key] = (c[key] or 0) + 1
end

-- `f()` or `fallback` when the primitive fails: one unavailable source (GitHub down, no
-- cost data yet) must not blank the whole dashboard.
local function try<T>(f: () -> T, fallback: T): T
    local ok, v = pcall(f)
    if ok then
        return v
    end
    return fallback
end

local function health(c): string
    if (c.blocked or 0) > 0 or (c.failed_builds or 0) > 0 then
        return "attention"
    elseif (c.builds or 0) > 0 or (c.running or 0) > 0 or (c.in_progress or 0) > 0 then
        return "busy"
    end
    return "idle"
end

local function source(_ctx)
    local counts = {}
    for _, t in try(function() return vett.task.list({}) end, {}) do
        if ACTIVE_TASK[t.status] then
            bump(counts, t.project, "tasks")
            bump(counts, t.project, t.status)
        end
    end
    for _, b in try(function() return vett.build.list({}) end, {}) do
        bump(counts, b.project, "builds")
    end
    for _, r in try(function() return vett.review.list({ limit = 200 }) end, {}) do
        if r.state == "queued" or r.state == "running" or r.state == "drafted" then
            bump(counts, r.project, r.state)
        end
    end
    -- The newest event per project, by project id.
    local last: { [string]: string } = {}
    for _, e in try(function() return vett.event.list({ limit = 500 }) end, {}) do
        if e.project then
            last[e.project] = e.at
        end
    end
    local rows = {}
    for _, p in vett.project.list() do
        local c = counts[p.name] or {}
        local cost = try(function() return vett.cost.summary({ project = p.name }) end, nil)
        table.insert(rows, {
            id = p.id,
            project = p.name,
            repo = p.repo,
            url = if p.repo ~= "" then { label = p.repo, uri = "https://github.com/" .. p.repo } else nil,
            root = p.root,
            branch = p.default_branch,
            registered = p.registered_at,
            last_activity = last[p.id],
            health = health(c),
            tasks = c.tasks or 0,
            planned = (c.planned or 0) + (c.claimed or 0),
            in_progress = c.in_progress or 0,
            in_review = c.in_review or 0,
            blocked = c.blocked or 0,
            builds = c.builds or 0,
            reviews_queued = c.queued or 0,
            reviews_running = c.running or 0,
            drafts = c.drafted or 0,
            cost_today = if cost then cost.today_total.cost_usd else 0,
            cost_week = if cost then cost.week_total.cost_usd else 0,
        })
    end
    table.sort(rows, function(a, b)
        return a.project < b.project
    end)
    return rows
end

local function sum(rows, key: string): number
    local n = 0
    for _, r in rows do
        n += (r[key] or 0)
    end
    return n
end

local function summary(rows)
    local names: { [string]: string } = {}
    for _, r in rows do
        names[r.id] = r.project
    end
    local totals = { projects = #rows }
    for _, k in { "tasks", "planned", "in_progress", "in_review", "blocked", "builds", "reviews_queued", "reviews_running", "drafts", "cost_today", "cost_week" } do
        totals[k] = sum(rows, k)
    end

    local cost = try(function() return vett.cost.summary({}) end, nil)
    local daily = {}
    if cost then
        for i = math.max(1, #cost.daily - 6), #cost.daily do
            table.insert(daily, { day = cost.daily[i].day, cost = cost.daily[i].cost_usd })
        end
    end

    local builds = {}
    for _, b in try(function() return vett.build.list({}) end, {}) do
        table.insert(builds, {
            id = b.short_id,
            project = b.project or "",
            state = b.state,
            command = b.command,
            since = b.started_at or b.queued_at,
            waiting = b.waiting,
        })
    end
    local reviews = {}
    for _, r in try(function() return vett.review.list({ limit = 200 }) end, {}) do
        if r.state == "queued" or r.state == "running" or r.state == "drafted" then
            table.insert(reviews, { id = r.short_id, project = r.project, number = r.number, title = r.title, state = r.state })
        end
    end

    local events = {}
    local list = try(function() return vett.event.list({ limit = 12 }) end, {})
    for i = #list, 1, -1 do
        local e = list[i]
        table.insert(events, { at = e.at, kind = e.kind, project = if e.project then names[e.project] else nil })
    end

    local gh = try(function() return vett.system.github_limits({}) end, nil)
    local status = try(function() return vett.system.status() end, nil)
    return {
        totals = totals,
        cost = if cost
            then {
                today = cost.today_total.cost_usd,
                week = cost.week_total.cost_usd,
                cap = cost.cap.cap_usd,
                spent = cost.cap.spent_usd,
                level = cost.cap.level,
                daily = daily,
            }
            else nil,
        builds = builds,
        reviews = reviews,
        events = events,
        github = if gh
            then {
                remaining = gh.rest.remaining,
                limit = gh.rest.limit,
                low = gh.rest.low or gh.graphql.low,
                graphql_remaining = gh.graphql.remaining,
                reset = gh.rest.reset,
            }
            else nil,
        daemon = if status then { version = status.version, uptime_secs = status.uptime_secs } else nil,
    }
end

local function args_of(ctx): any
    local a = {}
    for k, v in ctx.args or {} do
        if v ~= "" then
            a[k] = v
        end
    end
    return a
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
            { key = "url", kind = "text", sortable = false },
            { key = "root", kind = "text", sortable = false },
            { key = "branch", kind = "text" },
            { key = "registered", kind = "time" },
            { key = "last_activity", kind = "time" },
            { key = "health", kind = "enum", values = { "attention", "busy", "idle" }, is = true },
            { key = "tasks", kind = "number" },
            { key = "planned", kind = "number" },
            { key = "in_progress", kind = "number" },
            { key = "in_review", kind = "number" },
            { key = "blocked", kind = "number" },
            { key = "builds", kind = "number" },
            { key = "reviews_queued", kind = "number" },
            { key = "reviews_running", kind = "number" },
            { key = "drafts", kind = "number" },
            { key = "cost_today", kind = "number" },
            { key = "cost_week", kind = "number" },
        },
        columns = {
            { key = "project", title = "project", width = 18 },
            { key = "health", title = "state", width = 9 },
            { key = "tasks", title = "tasks", width = 5 },
            { key = "in_progress", title = "doing", width = 5 },
            { key = "blocked", title = "blocked", width = 7 },
            { key = "builds", title = "builds", width = 6 },
            { key = "reviews_running", title = "reviews", width = 7 },
            { key = "drafts", title = "drafts", width = 6 },
            { key = "cost_today", title = "today $", width = 8 },
            { key = "last_activity", title = "active", width = 8 },
        },
        rules = {
            { name = "attention", label = "Needs attention", tone = "danger", when = "is:attention" },
            { name = "drafts", label = "Drafts to post", tone = "info", when = "drafts:>0" },
            { name = "busy", label = "Busy", tone = "warning", when = "is:busy" },
        },
        source = source,
        summary = summary,
        actions = {
            task = {
                label = "New task",
                key = "n",
                rows = "one",
                run = function(ctx)
                    local a, r = args_of(ctx), ctx.rows[1]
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
            add = {
                label = "Add project",
                key = "A",
                -- A form sends the highlighted row along; adding needs none.
                rows = "any",
                run = function(ctx)
                    local path = args_of(ctx).path
                    if path == nil then
                        error("give the path of a git repository")
                    end
                    return vett.project.register({ path = path })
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
            sync = {
                label = "Sync tasks with pull requests",
                key = "S",
                rows = "one",
                run = function(ctx)
                    return vett.task.sync_prs({ project = ctx.rows[1].project })
                end,
            },
        },
        refresh_on = { "project.*", "task.*", "build.*", "review.*", "cost.*", "pr.*" },
        -- Cost and the GitHub budget change without events.
        refresh_every = "1m",
    },
}

M.commands = {
    -- `vett run register_project --arg path=/abs/path/to/repo`.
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
