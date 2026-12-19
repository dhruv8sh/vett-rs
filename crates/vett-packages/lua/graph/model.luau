--!strict
-- The issue dependency graph across registered repositories: what is ready, what blocks
-- what, and the critical paths of milestones.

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

-- `#12` within one repository, `owner/name#12` across several.
local function shortener(nodes)
    local repos = {}
    local n = 0
    for _, node in nodes do
        if not repos[node.repo] then
            repos[node.repo] = true
            n += 1
        end
    end
    return function(key: string): string
        if n > 1 then
            return key
        end
        return string.match(key, "(#%d+)$") or key
    end
end

local render

local function export(a)
    local format = a.format or string.match(a.path or "", "%.(%w+)$") or "md"
    if format == "markdown" then
        format = "md"
    end
    if format ~= "md" and format ~= "mmd" and format ~= "dot" then
        error("format is md, mmd or dot, not `" .. tostring(format) .. "`")
    end
    local g = vett.issue.graph({ state = a.state, milestone = a.milestone, labels = a.labels })
    return vett.fs.write({ path = a.path, text = render(g, format), create = true })
end

local function source(_ctx)
    local names = project_names()
    local g = vett.issue.graph({})
    local short = shortener(g.nodes)
    local open, critical = {}, {}
    for _, node in g.nodes do
        open[node.key] = node.state == "open"
    end
    for _, c in g.critical_paths do
        for _, k in c.path do
            critical[k] = true
        end
    end
    local rows = {}
    for _, node in g.nodes do
        local blockers = {}
        for _, b in node.blocked_by or {} do
            if open[b] then
                table.insert(blockers, short(b))
            end
        end
        table.insert(rows, {
            key = node.key,
            issue = short(node.key),
            project = names[node.repo],
            repo = node.repo,
            number = node.number,
            title = if node.context then node.title .. "  (outside the filter)" else node.title,
            state = node.state,
            status = node.status,
            author = node.author,
            assignees = tags(node.assignees),
            labels = tags(node.labels),
            milestone = node.milestone,
            board = if node.board_status then node.board_status.name else nil,
            parent = if node.parent then short(node.parent) else nil,
            blocked_by = tags(blockers),
            blockers = #blockers,
            prs = if node.closing_prs then #node.closing_prs else 0,
            size = node.size,
            critical = critical[node.key] == true,
            context = node.context == true,
            url = node.url,
        })
    end
    return rows
end

-- Mermaid (`md` in a fence, or bare `mmd`) or Graphviz `dot` of the graph's blocking edges.
function render(g, format: string): string
    local id = function(k: string): string
        return (string.gsub(k, "[^%w]", "_"))
    end
    local lines = {}
    if format == "dot" then
        table.insert(lines, "digraph issues {")
        for _, n in g.nodes do
            table.insert(lines, string.format('  %s [label="%s"];', id(n.key), (string.gsub(n.key .. " " .. n.title, '"', "'"))))
            for _, b in n.blocked_by or {} do
                table.insert(lines, string.format("  %s -> %s;", id(b), id(n.key)))
            end
        end
        table.insert(lines, "}")
    else
        table.insert(lines, "graph TD")
        for _, n in g.nodes do
            table.insert(lines, string.format('  %s["%s"]', id(n.key), (string.gsub(n.key .. " " .. n.title, '"', "'"))))
            for _, b in n.blocked_by or {} do
                table.insert(lines, string.format("  %s --> %s", id(b), id(n.key)))
            end
        end
        if format == "md" then
            table.insert(lines, 1, "```mermaid")
            table.insert(lines, "```")
        end
    end
    return table.concat(lines, "\n") .. "\n"
end

M.tabs = {
    graph = {
        title = "Issue graph",
        icon = "graph",
        shortcut = "g",
        position = 80,
        key = "key",
        fields = {
            { key = "issue", kind = "text", text = true },
            { key = "key", kind = "text" },
            { key = "project", kind = "text", text = true },
            { key = "repo", kind = "text" },
            { key = "number", kind = "number" },
            { key = "title", kind = "text", text = true },
            { key = "state", kind = "enum", values = { "open", "closed", "merged" } },
            {
                key = "status",
                kind = "enum",
                values = { "ready", "blocked", "in_progress", "epic", "done" },
                is = true,
            },
            { key = "author", kind = "text", aliases = { "by" } },
            { key = "assignees", kind = "tags", aliases = { "assignee" } },
            { key = "labels", kind = "tags", aliases = { "label" } },
            { key = "milestone", kind = "text" },
            { key = "board", kind = "text" },
            { key = "parent", kind = "text" },
            { key = "blocked_by", kind = "tags" },
            { key = "blockers", kind = "number" },
            { key = "prs", kind = "number" },
            { key = "size", kind = "number" },
            { key = "critical", kind = "bool" },
            { key = "context", kind = "bool" },
            { key = "url", kind = "text", sortable = false },
        },
        columns = {
            { key = "issue", title = "issue" },
            { key = "title", title = "title" },
            { key = "status", title = "status", width = 11 },
            { key = "milestone", title = "milestone" },
            { key = "blocked_by", title = "blocked by" },
            { key = "assignees", title = "assignees" },
        },
        rules = {
            { name = "critical", label = "Critical path", tone = "warning", when = "is:critical -is:done" },
            { name = "blocked", label = "Blocked", tone = "danger", when = "is:blocked" },
            { name = "ready", label = "Ready", tone = "success", when = "is:ready" },
            { name = "in_progress", label = "In progress", tone = "info", when = "is:in_progress" },
        },
        source = source,
        actions = {
            block = {
                label = "Blocked by…",
                key = "b",
                rows = "one",
                run = function(ctx)
                    local a, r = given(ctx.args), ctx.rows[1]
                    return vett.issue.set_blocked_by({ repo = r.repo, number = r.number, by = a.by, blocked = true })
                end,
            },
            unblock = {
                label = "Remove blocker",
                key = "u",
                rows = "one",
                run = function(ctx)
                    local a, r = given(ctx.args), ctx.rows[1]
                    return vett.issue.set_blocked_by({ repo = r.repo, number = r.number, by = a.by, blocked = false })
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
            -- The export wizard: `export_graph` as an action (rows are ignored).
            export = {
                label = "Export the graph",
                key = "x",
                rows = "any",
                run = function(ctx)
                    return export(given(ctx.args))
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
        refresh_on = { "issue.*", "forge.*", "pr.merged" },
        refresh_every = "2m",
    },
}

M.commands = {
    -- `vett run export_graph '{"path":"docs/issues.md","format":"md"}'` (md, mmd or dot);
    -- the path is inside a registered project.
    export_graph = {
        run = function(args)
            return export(args or {})
        end,
    },
}

return M
