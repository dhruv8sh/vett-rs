--!strict
-- Milestones of every registered repository (`milestones`) and the issues and pull
-- requests of the open ones (`milestone_items`).

local M = {}

local function project_names(): { [string]: string }
    local by = {}
    for _, p in vett.project.list() do
        by[p.repo] = p.name
    end
    return by
end

local function tags(list: { string }?): { string }?
    if list == nil or #list == 0 then
        return nil
    end
    return list
end

-- Form values arrive as text: "" is absent, numbers may be text, label lists may be
-- `a, b` text and `edit = "+a -b"` adds and removes.
local function given(a)
    local out = {}
    for k, v in a or {} do
        if v ~= "" then
            out[k] = v
        end
    end
    for _, k in { "by", "parent", "number" } do
        if type(out[k]) == "string" then
            out[k] = tonumber((string.gsub(out[k], "^#", "")))
        end
    end
    local function words(s)
        local l = {}
        for w in string.gmatch(s, "[^,%s]+") do
            table.insert(l, w)
        end
        return l
    end
    for _, k in { "add", "remove", "labels", "only" } do
        if type(out[k]) == "string" then
            out[k] = words(out[k])
        end
    end
    if type(out.edit) == "string" then
        local add, remove = out.add or {}, out.remove or {}
        for _, w in words(out.edit) do
            if string.sub(w, 1, 1) == "-" then
                table.insert(remove, string.sub(w, 2))
            else
                table.insert(add, (string.gsub(w, "^%+", "")))
            end
        end
        out.add = if #add > 0 then add else nil
        out.remove = if #remove > 0 then remove else nil
        out.edit = nil
    end
    if type(out.due_on) == "string" and #out.due_on == 10 then
        out.due_on = out.due_on .. "T12:00:00Z"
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

local function milestones(_ctx)
    local names = project_names()
    local rows = {}
    for _, m in vett.milestone.list({}).items do
        table.insert(rows, {
            id = m.repo .. "/" .. m.number,
            project = names[m.repo],
            repo = m.repo,
            number = m.number,
            title = m.title,
            description = m.description,
            due = m.due_on,
            state = m.state,
            open = m.open_issues,
            closed = m.closed_issues,
            high = m.open_high_priority,
            progress = m.percent_complete,
            url = m.url,
        })
    end
    return rows
end

local function items(_ctx)
    local names = project_names()
    local rows = {}
    for _, m in vett.milestone.list({}).items do
        if m.state == "open" then
            for _, it in vett.milestone.items({ repo = m.repo, number = m.number }).items do
                local blockers = {}
                for _, b in it.blocked_by or {} do
                    table.insert(blockers, "#" .. b)
                end
                table.insert(rows, {
                    id = it.repo .. "#" .. it.number,
                    project = names[it.repo],
                    repo = it.repo,
                    kind = it.kind,
                    number = it.number,
                    title = it.title,
                    author = it.author,
                    state = it.state,
                    milestone = it.milestone or m.title,
                    labels = tags(it.labels),
                    status = if it.board_status then it.board_status.name else nil,
                    prs = if it.linked_prs then #it.linked_prs else 0,
                    parent = it.parent,
                    blocked_by = tags(blockers),
                    updated = it.updated_at,
                    url = it.url,
                })
            end
        end
    end
    return rows
end

local function create_issue(a)
    return vett.issue.create({
        project = a.project,
        title = a.title,
        body = a.body,
        milestone = a.milestone,
        labels = a.labels,
        status = a.status,
        parent = a.parent,
        blocked_by = a.blocked_by,
    })
end

-- The agent drafts the issue from `description`; it is opened with the draft's title and
-- body (or the ones given).
local function draft_and_create(a)
    local title, body = a.title, a.body
    if title == nil then
        local d = vett.issue.draft({
            project = a.project,
            description = a.description,
            milestone = a.milestone,
            model = a.model,
            effort = a.effort,
        })
        if d.dry_run then
            title = "(drafted by the agent)"
        else
            title, body = d.title, d.body
        end
    end
    return create_issue({
        project = a.project,
        title = title,
        body = body,
        milestone = a.milestone,
        labels = a.labels,
        status = a.status,
    })
end

local function new_milestone(a)
    local title = a.title
    if title == nil then
        local next = vett.milestone.next({ repo = a.repo, bump = a.bump })
        title = next.version
    end
    return vett.milestone.create({
        repo = a.repo,
        title = title,
        description = a.description,
        due_on = a.due_on,
    })
end

M.tabs = {
    milestones = {
        title = "Milestones",
        icon = "milestone",
        shortcut = "m",
        position = 60,
        key = "id",
        fields = {
            { key = "project", kind = "text", text = true },
            { key = "repo", kind = "text", text = true },
            { key = "number", kind = "number" },
            { key = "title", kind = "text", text = true },
            { key = "description", kind = "text", text = true, sortable = false },
            { key = "due", kind = "time" },
            { key = "state", kind = "enum", values = { "open", "closed" }, is = true },
            { key = "open", kind = "number" },
            { key = "closed", kind = "number" },
            { key = "high", kind = "number", aliases = { "p0p1" } },
            { key = "progress", kind = "number" },
            { key = "url", kind = "text", sortable = false },
        },
        columns = {
            { key = "repo", title = "repo" },
            { key = "title", title = "title" },
            { key = "due", title = "due", width = 10 },
            { key = "open", title = "open", width = 5 },
            { key = "high", title = "p0/p1", width = 5 },
            { key = "closed", title = "closed", width = 6 },
            { key = "progress", title = "progress", width = 10 },
            { key = "state", title = "state", width = 6 },
        },
        rules = {
            { name = "overdue", label = "Overdue", tone = "danger", when = "is:open due:<0s" },
            { name = "high_open", label = "P0/P1 open", tone = "warning", when = "is:open high:>0" },
            { name = "done", label = "Ready to close", tone = "success", when = "is:open open:0 closed:>0" },
        },
        source = milestones,
        actions = {
            new = {
                label = "New milestone",
                key = "n",
                -- Any: the wizard's form submits with the focused row.
                rows = "any",
                run = function(ctx)
                    return new_milestone(given(ctx.args))
                end,
            },
            edit = {
                label = "Edit",
                key = "e",
                rows = "one",
                run = function(ctx)
                    local a, r = given(ctx.args), ctx.rows[1]
                    return vett.milestone.edit({
                        repo = r.repo,
                        milestone = r.title,
                        title = a.title,
                        description = a.description,
                        due_on = a.due_on,
                        clear_due = a.clear_due,
                    })
                end,
            },
            roll = {
                label = "Roll open items",
                key = "R",
                rows = "one",
                run = function(ctx)
                    local a, r = given(ctx.args), ctx.rows[1]
                    return vett.milestone.roll({ repo = r.repo, from = r.title, to = a.to, only = a.only })
                end,
            },
            close = {
                label = "Close",
                key = "x",
                rows = "one",
                run = function(ctx)
                    local a, r = given(ctx.args), ctx.rows[1]
                    return vett.milestone.close({
                        repo = r.repo,
                        milestone = r.title,
                        roll_to = a.roll_to,
                        force = a.force,
                    })
                end,
            },
            reopen = {
                label = "Reopen",
                key = "O",
                rows = "one",
                run = function(ctx)
                    local r = ctx.rows[1]
                    return vett.milestone.reopen({ repo = r.repo, milestone = r.title })
                end,
            },
            issue = {
                label = "New issue (agent drafts)",
                key = "I",
                rows = "one",
                confirm = "always",
                run = function(ctx)
                    local a, r = given(ctx.args), ctx.rows[1]
                    a.project = r.project or r.repo
                    a.milestone = r.title
                    return draft_and_create(a)
                end,
            },
        },
        refresh_on = { "forge.*", "issue.*", "pr.merged" },
        refresh_every = "90s",
    },
    milestone_items = {
        title = "Milestone items",
        icon = "issue",
        position = 61,
        parent = "milestones",
        key = "id",
        fields = {
            { key = "project", kind = "text", text = true },
            { key = "repo", kind = "text" },
            { key = "kind", kind = "enum", values = { "issue", "pr" }, is = true },
            { key = "number", kind = "number" },
            { key = "title", kind = "text", text = true },
            { key = "author", kind = "text", aliases = { "by" } },
            { key = "state", kind = "enum", values = { "open", "closed", "merged" }, is = true },
            { key = "milestone", kind = "text", text = true },
            { key = "labels", kind = "tags", aliases = { "label" } },
            { key = "status", kind = "text" },
            { key = "prs", kind = "number" },
            { key = "parent", kind = "number" },
            { key = "blocked_by", kind = "tags" },
            { key = "updated", kind = "time" },
            { key = "url", kind = "text", sortable = false },
        },
        columns = {
            { key = "state", title = "", width = 6 },
            { key = "number", title = "#", width = 6 },
            { key = "kind", title = "", width = 5 },
            { key = "title", title = "title" },
            { key = "status", title = "status", width = 12 },
            { key = "labels", title = "labels" },
            { key = "author", title = "author" },
            { key = "updated", title = "updated", width = 8 },
        },
        rules = {
            { name = "blocked", label = "Blocked", tone = "warning", when = "is:open -no:blocked_by" },
            { name = "no_pr", label = "No PR", tone = "muted", when = "is:open is:issue prs:0" },
        },
        source = items,
        actions = {
            milestone = {
                label = "Set milestone",
                key = "m",
                rows = "many",
                run = function(ctx)
                    local a = given(ctx.args)
                    return each(ctx, function(r)
                        return vett.forge.set_milestone({
                            repo = r.repo,
                            number = r.number,
                            kind = r.kind,
                            milestone = a.milestone,
                        })
                    end)
                end,
            },
            labels = {
                label = "Edit labels",
                key = "L",
                rows = "many",
                run = function(ctx)
                    local a = given(ctx.args)
                    return each(ctx, function(r)
                        return vett.forge.edit_labels({
                            repo = r.repo,
                            number = r.number,
                            kind = r.kind,
                            add = a.add,
                            remove = a.remove,
                        })
                    end)
                end,
            },
            parent = {
                label = "Set parent",
                key = "P",
                rows = "many",
                run = function(ctx)
                    local a = given(ctx.args)
                    return each(ctx, function(r)
                        return vett.issue.set_parent({ repo = r.repo, number = r.number, parent = a.parent })
                    end)
                end,
            },
            blocker = {
                label = "Add / remove blocker",
                key = "B",
                rows = "one",
                run = function(ctx)
                    local a, r = given(ctx.args), ctx.rows[1]
                    return vett.issue.set_blocked_by({
                        repo = r.repo,
                        number = r.number,
                        by = a.by,
                        blocked = if a.blocked ~= nil then a.blocked else true,
                    })
                end,
            },
            task = {
                label = "Start a task",
                key = "l",
                rows = "one",
                run = function(ctx)
                    local a, r = given(ctx.args), ctx.rows[1]
                    return vett.task.create({
                        name = a.name or string.format("issue %d %s", r.number, r.title),
                        project = r.project or r.repo,
                        issue = r.number,
                        base = a.base,
                        priority = a.priority,
                    })
                end,
            },
        },
        refresh_on = { "forge.*", "issue.*", "pr.*" },
        refresh_every = "90s",
    },
}

M.commands = {
    -- `vett run new_milestone '{"repo":"o/app","bump":"minor"}'` (or a `title`).
    new_milestone = {
        run = function(args)
            return new_milestone(args or {})
        end,
    },
    -- `vett run new_issue '{"project":"app","title":"...","body":"..."}'`.
    new_issue = {
        run = function(args)
            return create_issue(args or {})
        end,
    },
    -- The agent drafts the issue from `description`, then it is opened.
    draft_issue = {
        run = function(args)
            return draft_and_create(args or {})
        end,
    },
}

return M
