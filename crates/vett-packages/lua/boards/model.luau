--!strict
-- The items of every table view of the GitHub Projects boards linked to registered
-- repositories. An item in several views is a row per view; `view:` narrows to one.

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

local function source(_ctx)
    local names = project_names()
    local rows = {}
    for _, b in vett.board.views({}).items do
        for _, v in b.views do
            local list = vett.board.view_items({ repo = b.repo, board = b.board, view = v.number })
            for _, it in list.items do
                local blockers = {}
                for _, n in it.blocked_by or {} do
                    table.insert(blockers, "#" .. n)
                end
                table.insert(rows, {
                    id = string.format("%s/%d/%d/%s#%d", b.repo, b.board, v.number, it.repo, it.number),
                    project = names[it.repo],
                    board = b.title,
                    board_repo = b.repo,
                    board_number = b.board,
                    view = v.name,
                    repo = it.repo,
                    number = it.number,
                    title = it.title,
                    state = it.state,
                    status = if it.status then it.status.name else nil,
                    priority = if it.priority then it.priority.name else nil,
                    who = it.who,
                    milestone = it.milestone,
                    labels = tags(it.labels),
                    prs = if it.linked_prs then #it.linked_prs else 0,
                    parent = it.parent,
                    blocked_by = tags(blockers),
                    url = it.url,
                })
            end
        end
    end
    return rows
end

M.tabs = {
    boards = {
        title = "Boards",
        icon = "board",
        position = 65,
        key = "id",
        fields = {
            { key = "project", kind = "text", text = true },
            { key = "board", kind = "text", text = true },
            { key = "board_repo", kind = "text" },
            { key = "board_number", kind = "number" },
            { key = "view", kind = "text", text = true },
            { key = "repo", kind = "text" },
            { key = "number", kind = "number" },
            { key = "title", kind = "text", text = true },
            { key = "state", kind = "enum", values = { "open", "closed", "merged" }, is = true },
            { key = "status", kind = "text", text = true },
            { key = "priority", kind = "text", aliases = { "prio" } },
            { key = "who", kind = "text", text = true, aliases = { "assignee" } },
            { key = "milestone", kind = "text" },
            { key = "labels", kind = "tags", aliases = { "label" } },
            { key = "prs", kind = "number" },
            { key = "parent", kind = "number" },
            { key = "blocked_by", kind = "tags" },
            { key = "url", kind = "text", sortable = false },
        },
        columns = {
            { key = "view", title = "view", width = 12 },
            { key = "status", title = "status", width = 12 },
            { key = "number", title = "#", width = 6 },
            { key = "priority", title = "prio", width = 5 },
            { key = "who", title = "who", width = 14 },
            { key = "title", title = "title" },
            { key = "prs", title = "PRs", width = 4 },
        },
        rules = {
            { name = "blocked", label = "Blocked", tone = "warning", when = "is:open -no:blocked_by" },
        },
        source = source,
        actions = {
            status = {
                label = "Set status",
                key = "S",
                rows = "many",
                run = function(ctx)
                    local a = given(ctx.args)
                    return each(ctx, function(r)
                        return vett.forge.set_status({
                            repo = r.repo,
                            number = r.number,
                            kind = "issue",
                            status = a.status,
                        })
                    end)
                end,
            },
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
                            kind = "issue",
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
                            kind = "issue",
                            add = a.add,
                            remove = a.remove,
                        })
                    end)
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
        refresh_on = { "forge.*", "issue.*" },
        refresh_every = "2m",
    },
}

return M
