--!strict
-- Tasks of every registered project, most urgent first, then most recently updated.

local M = {}

local PRIORITIES = { "urgent", "high", "normal", "low" }
local RANK = { urgent = 1, high = 2, normal = 3, low = 4 }

local function source(_ctx)
    local rows = {}
    for _, t in vett.task.list({}) do
        local priority = t.priority or "normal"
        table.insert(rows, {
            id = t.id,
            slug = t.slug,
            name = t.name,
            project = t.project,
            repo = t.repo,
            status = t.status,
            kind = t.kind,
            priority = priority,
            rank = RANK[priority] or 3,
            owner = t.owner,
            branch = t.branch,
            base = t.base,
            worktree = t.worktree,
            pr = t.pr_number,
            issue = t.issue,
            created = t.created_at,
            updated = t.updated_at,
        })
    end
    -- RFC 3339 times from the daemon sort as text (all UTC, same precision).
    table.sort(rows, function(a, b)
        if a.rank ~= b.rank then
            return a.rank < b.rank
        end
        if a.updated ~= b.updated then
            return a.updated > b.updated
        end
        return a.slug < b.slug
    end)
    return rows
end

-- The priority `step` places above (-1) or below (+1) `p`, clamped.
local function step(p: string, by: number): string
    local i = math.clamp((RANK[p] or 3) + by, 1, #PRIORITIES)
    return PRIORITIES[i]
end

-- Form values arrive as text; an empty field means "not given".
local function given(a)
    local out = {}
    for k, v in a or {} do
        if v ~= "" then
            out[k] = v
        end
    end
    return out
end

local function each(ctx, f)
    local out = {}
    for _, r in ctx.rows do
        table.insert(out, f(r))
    end
    return out
end

local function set_priority(ctx, by: number)
    return each(ctx, function(r)
        return vett.task.set_priority({ key = r.id, priority = step(r.priority, by) })
    end)
end

-- The fields `task.create` takes, from a command's or action's arguments.
local function create_args(a, project: string?)
    return {
        name = a.name,
        project = project or a.project,
        kind = a.kind,
        base = a.base,
        priority = a.priority,
        issue = a.issue,
        pr = a.pr,
        adopt_pr = a.adopt_pr,
        owned_paths = a.owned_paths,
    }
end

M.tabs = {
    tasks = {
        title = "Tasks",
        icon = "task",
        shortcut = "t",
        position = 50,
        key = "id",
        fields = {
            { key = "slug", kind = "text", text = true, aliases = { "task" } },
            { key = "name", kind = "text", text = true },
            { key = "project", kind = "text", text = true },
            { key = "repo", kind = "text" },
            {
                key = "status",
                kind = "enum",
                values = { "planned", "claimed", "in_progress", "in_review", "done", "blocked", "abandoned" },
                is = true,
                aliases = { "state" },
            },
            { key = "kind", kind = "enum", values = { "dev", "review", "triage", "custom" } },
            { key = "priority", kind = "enum", values = PRIORITIES, aliases = { "prio" } },
            { key = "rank", kind = "number" },
            { key = "owner", kind = "text" },
            { key = "branch", kind = "text", text = true },
            { key = "base", kind = "text" },
            { key = "worktree", kind = "text", sortable = false },
            { key = "pr", kind = "number" },
            { key = "issue", kind = "number" },
            { key = "created", kind = "time" },
            { key = "updated", kind = "time" },
        },
        columns = {
            { key = "priority", title = "!", width = 6 },
            { key = "slug", title = "task" },
            { key = "project", title = "project" },
            { key = "status", title = "state", width = 11 },
            { key = "kind", title = "kind", width = 7 },
            { key = "branch", title = "branch" },
            { key = "worktree", title = "worktree" },
        },
        rules = {
            { name = "urgent", label = "Urgent", tone = "danger", when = "priority:urgent -is:done -is:abandoned" },
            { name = "blocked", label = "Blocked", tone = "warning", when = "is:blocked" },
            { name = "high", label = "High", tone = "warning", when = "priority:high -is:done -is:abandoned" },
            { name = "stale", label = "Stale", tone = "muted", when = "updated:<14d -is:done -is:abandoned" },
        },
        source = source,
        actions = {
            raise = {
                label = "Raise priority",
                key = "+",
                rows = "many",
                run = function(ctx)
                    return set_priority(ctx, -1)
                end,
            },
            lower = {
                label = "Lower priority",
                key = "-",
                rows = "many",
                run = function(ctx)
                    return set_priority(ctx, 1)
                end,
            },
            status = {
                label = "Set status",
                key = "S",
                rows = "many",
                run = function(ctx)
                    local a = ctx.args or {}
                    return each(ctx, function(r)
                        return vett.task.set_status({ key = r.id, status = a.status })
                    end)
                end,
            },
            delete = {
                label = "Delete",
                key = "x",
                rows = "one",
                run = function(ctx)
                    local a, r = ctx.args or {}, ctx.rows[1]
                    return vett.task.delete({
                        key = r.id,
                        remove_worktree = if a.remove_worktree ~= nil then a.remove_worktree else true,
                        delete_branch = a.delete_branch,
                        force = a.force,
                    })
                end,
            },
            abandon = {
                label = "Abandon",
                key = "A",
                rows = "one",
                run = function(ctx)
                    local a, r = ctx.args or {}, ctx.rows[1]
                    return vett.task.abandon({
                        key = r.id,
                        remove_worktree = a.remove_worktree,
                        force = a.force,
                    })
                end,
            },
            -- The new-task wizard: `new_task` as an action (any focused row is ignored).
            create = {
                label = "New task",
                key = "n",
                rows = "any",
                run = function(ctx)
                    local a = given(ctx.args)
                    if type(a.issue) == "string" then
                        a.issue = tonumber((string.gsub(a.issue, "^#", "")))
                    end
                    return vett.task.create(create_args(a, nil))
                end,
            },
            -- The agent drafts the title and body unless given; then the branch is pushed
            -- and the pull request opened.
            open_pr = {
                label = "Open pull request",
                key = "p",
                rows = "one",
                confirm = "always",
                run = function(ctx)
                    local a, r = given(ctx.args), ctx.rows[1]
                    local title, body = a.title, a.body
                    if title == nil then
                        local d = vett.pr.draft({ key = r.id, base = a.base, model = a.model, effort = a.effort })
                        if d.dry_run then
                            title, body = "(drafted by the agent)", nil
                        else
                            title, body = d.title, d.body
                        end
                    end
                    return vett.pr.create({
                        key = r.id,
                        title = title,
                        body = body,
                        base = a.base,
                        draft = a.draft,
                        milestone = a.milestone,
                        labels = a.labels,
                    })
                end,
            },
            -- What the task's session runs as, recorded as launched. The surface opens the
            -- terminal with the returned plan (`args.terminal` names it).
            launch = {
                label = "Launch",
                key = "l",
                rows = "one",
                confirm = "always",
                run = function(ctx)
                    local a, r = given(ctx.args), ctx.rows[1]
                    if type(a.mentions) == "string" then
                        local m = {}
                        for w in string.gmatch(a.mentions, "[^,%s]+") do
                            table.insert(m, (string.gsub(w, "^@", "")))
                        end
                        a.mentions = m
                    end
                    local plan = vett.task.launch_plan({
                        key = r.id,
                        mentions = a.mentions,
                        profile = a.profile,
                        persona = a.persona,
                        model = a.model,
                        effort = a.effort,
                        permission_mode = a.permission_mode,
                        context = a.context,
                    })
                    local launched = vett.task.record_launch({
                        key = r.id,
                        mode = a.mode or plan.mode,
                        effort = a.effort or plan.effort,
                        terminal = a.terminal or "default",
                        launcher = a.launcher,
                    })
                    return { plan = plan, task = launched }
                end,
            },
        },
        refresh_on = { "task.*", "worktree.*", "pr.created", "pr.merged" },
    },
}

M.commands = {
    -- `vett run new_task '{"name":"fix login","project":"vett","priority":"high"}'`.
    new_task = {
        run = function(args)
            return vett.task.create(create_args(args or {}, nil))
        end,
    },
    -- Asks the helper agent which branch a new task should start from.
    suggest_base = {
        run = function(args)
            local a = args or {}
            return vett.task.suggest_base({
                project = a.project,
                issue = a.issue,
                model = a.model,
                effort = a.effort,
            })
        end,
    },
    -- Moves tasks along as their pull requests open, merge or close.
    sync_tasks = {
        run = function(args)
            return vett.task.sync_prs({ project = (args or {}).project })
        end,
    },
}

return M
