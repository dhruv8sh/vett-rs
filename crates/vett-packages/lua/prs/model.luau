--!strict
-- Your open pull requests across registered projects: CI, conflicts and what needs your
-- action. Review requests are the `reviews` package's.

local M = {}

-- `owner/name` to project name, for the `project` field frontends focus on.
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

-- `conflict ✘ CI`, `● CI`, `✔ CI` or `–`, as the checks column always showed them.
local function checks_text(conflict: boolean, ci: string): string
    local parts = {}
    if conflict then
        table.insert(parts, "conflict")
    end
    if ci == "failure" then
        table.insert(parts, "✘ CI")
    elseif ci == "pending" then
        table.insert(parts, "● CI")
    elseif ci == "success" then
        table.insert(parts, "✔ CI")
    end
    if #parts == 0 then
        return "–"
    end
    return table.concat(parts, " ")
end

-- What needs your action: `✘ alice +1` (changes requested), `✎ 3` (unresolved threads).
local function needs_action(review: any, unresolved: number?): string
    local parts = {}
    local by = if review then review.changes_requested_by else nil
    if by and #by > 0 then
        local more = if #by > 1 then string.format(" +%d", #by - 1) else ""
        table.insert(parts, "✘ " .. by[1] .. more)
    end
    if unresolved and unresolved > 0 then
        table.insert(parts, string.format("✎ %d", unresolved))
    end
    return table.concat(parts, ", ")
end

local function source(_ctx)
    local names = project_names()
    local list = vett.pr.list({ scope = "all", state = "open", mine = true, limit = 500 })
    local rows = {}
    for _, pr in list.items do
        local ci = if pr.ci_status and pr.ci_status.state then pr.ci_status.state else "none"
        local conflict = pr.mergeable == "conflicting"
        table.insert(rows, {
            id = pr.repo .. "#" .. pr.number,
            project = names[pr.repo],
            repo = pr.repo,
            number = pr.number,
            title = pr.title,
            author = pr.author,
            state = pr.state,
            stage = if pr.draft then "draft" else "ready",
            branch = pr.head_ref,
            base = pr.base_ref,
            milestone = pr.milestone,
            labels = tags(pr.labels),
            status = if pr.board_status then pr.board_status.name else nil,
            ci = ci,
            conflict = conflict,
            checks = checks_text(conflict, ci),
            review = if pr.review_status then pr.review_status.status else nil,
            changes_by = tags(if pr.review_status then pr.review_status.changes_requested_by else nil),
            unresolved = pr.unresolved_threads or 0,
            reviews = needs_action(pr.review_status, pr.unresolved_threads),
            updated = pr.updated_at,
            url = pr.url,
        })
    end
    return rows
end

local function each(ctx, f)
    local out = {}
    for _, r in ctx.rows do
        table.insert(out, f(r))
    end
    return out
end

M.tabs = {
    prs = {
        title = "Pull requests",
        icon = "pr",
        shortcut = "p",
        position = 20,
        key = "id",
        fields = {
            { key = "project", kind = "text", text = true },
            { key = "repo", kind = "text", text = true },
            { key = "number", kind = "number" },
            { key = "title", kind = "text", text = true },
            { key = "author", kind = "text", aliases = { "by" } },
            { key = "state", kind = "enum", values = { "open", "closed", "merged" } },
            { key = "stage", kind = "enum", values = { "draft", "ready" }, is = true },
            { key = "branch", kind = "text", text = true },
            { key = "base", kind = "text" },
            { key = "milestone", kind = "text" },
            { key = "labels", kind = "tags", aliases = { "label" } },
            { key = "status", kind = "text" },
            { key = "ci", kind = "enum", values = { "success", "failure", "pending", "none" } },
            { key = "conflict", kind = "bool" },
            { key = "checks", kind = "text", sortable = false },
            { key = "review", kind = "text" },
            { key = "changes_by", kind = "tags" },
            { key = "unresolved", kind = "number" },
            { key = "reviews", kind = "text", sortable = false },
            { key = "updated", kind = "time" },
            { key = "url", kind = "text", sortable = false },
        },
        columns = {
            { key = "repo", title = "repo" },
            { key = "number", title = "#", width = 6 },
            { key = "title", title = "title" },
            { key = "stage", title = "", width = 5 },
            { key = "status", title = "status", width = 12 },
            { key = "checks", title = "checks", width = 13 },
            { key = "reviews", title = "reviews", width = 17 },
            { key = "branch", title = "branch" },
            { key = "updated", title = "updated", width = 8 },
        },
        rules = {
            { name = "ci_failing", label = "CI failing", tone = "danger", when = "ci:failure" },
            { name = "conflict", label = "Conflict", tone = "danger", when = "is:conflict" },
            {
                name = "changes_requested",
                label = "Changes requested",
                tone = "warning",
                when = "review:changes_requested",
            },
            { name = "unresolved", label = "Unresolved threads", tone = "info", when = "unresolved:>0" },
            { name = "stale", label = "Stale", tone = "muted", when = "updated:<14d" },
        },
        source = source,
        actions = {
            review = {
                label = "Start review",
                key = "s",
                rows = "many",
                confirm = "always",
                run = function(ctx)
                    local a = ctx.args or {}
                    local prs = each(ctx, function(r)
                        return { project = r.project or r.repo, number = r.number }
                    end)
                    return vett.review.start({
                        prs = prs,
                        effort = a.effort,
                        model = a.model,
                        priority = a.priority,
                        profile = a.profile,
                        agents = a.agents,
                        force_over_cap = a.force_over_cap,
                    })
                end,
            },
            merge = {
                label = "Merge",
                key = "M",
                rows = "one",
                run = function(ctx)
                    local a, r = ctx.args or {}, ctx.rows[1]
                    return vett.pr.merge({
                        repo = r.repo,
                        number = r.number,
                        method = a.method,
                        stack = a.stack,
                        force = a.force,
                    })
                end,
            },
            draft = {
                label = "Draft / ready",
                key = "d",
                rows = "many",
                run = function(ctx)
                    local a = ctx.args or {}
                    return each(ctx, function(r)
                        local draft = if a.draft ~= nil then a.draft else r.stage ~= "draft"
                        return vett.pr.set_draft({ repo = r.repo, number = r.number, draft = draft })
                    end)
                end,
            },
            milestone = {
                label = "Set milestone",
                key = "m",
                rows = "many",
                run = function(ctx)
                    local a = ctx.args or {}
                    return each(ctx, function(r)
                        return vett.forge.set_milestone({
                            repo = r.repo,
                            number = r.number,
                            kind = "pr",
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
                    local a = ctx.args or {}
                    return each(ctx, function(r)
                        return vett.forge.edit_labels({
                            repo = r.repo,
                            number = r.number,
                            kind = "pr",
                            add = a.add,
                            remove = a.remove,
                        })
                    end)
                end,
            },
            task = {
                label = "Task on this PR",
                key = "l",
                rows = "one",
                run = function(ctx)
                    local a, r = ctx.args or {}, ctx.rows[1]
                    return vett.task.create({
                        name = a.name or string.format("pr %d %s", r.number, r.title),
                        project = r.project or r.repo,
                        pr = r.number,
                        base = r.base,
                        priority = a.priority,
                    })
                end,
            },
            issue = {
                label = "New issue",
                key = "I",
                rows = "one",
                run = function(ctx)
                    local a, r = ctx.args or {}, ctx.rows[1]
                    return vett.issue.create({
                        project = r.project or r.repo,
                        title = a.title,
                        body = a.body,
                        labels = a.labels,
                        milestone = a.milestone,
                    })
                end,
            },
        },
        refresh_on = { "pr.*", "forge.*", "review.posted" },
        refresh_every = "90s",
    },
}

return M
