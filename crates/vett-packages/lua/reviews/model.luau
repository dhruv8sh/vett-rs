--!strict
-- Reviews: pull requests waiting for your review (`reviews`), and the review agents' runs
-- (`review_runs`) with their drafts to post.

local M = {}

local function tags(list: { string }?): { string }?
    if list == nil or #list == 0 then
        return nil
    end
    return list
end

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

-- Form values arrive as text: "" is "not given", numbers and lists come as text.
local function given(a)
    local out = {}
    for k, v in a or {} do
        if v ~= "" then
            out[k] = v
        end
    end
    if type(out.agents) == "string" then
        out.agents = tonumber(out.agents)
    end
    return out
end

local function words(v): { string }?
    if type(v) ~= "string" then
        return v
    end
    local out = {}
    for w in string.gmatch(v, "[^,%s]+") do
        table.insert(out, w)
    end
    return out
end

-- A draft comment as one line: `path:line severity: body`.
local function comment_line(c): string
    return string.format("%s:%d %s: %s", c.path, c.line, c.severity, c.body)
end

local function each(ctx, f)
    local out = {}
    for _, r in ctx.rows do
        table.insert(out, f(r))
    end
    return out
end

-- The start options a person picked (effort, model, profile, ...), passed through.
local function start_args(prs, a)
    return {
        prs = prs,
        effort = a.effort,
        model = a.model,
        agent = a.agent,
        priority = a.priority,
        agents = a.agents,
        guide = a.guide,
        guides = a.guides,
        profile = a.profile,
        persona = a.persona,
        context = a.context,
        force_over_cap = a.force_over_cap,
    }
end

local function requests(_ctx)
    local list = vett.review.requests({ limit = 500 })
    local rows = {}
    for _, r in list.items do
        local ci = if r.ci_status and r.ci_status.state then r.ci_status.state else "none"
        local conflict = r.mergeable == "conflicting"
        table.insert(rows, {
            id = r.repo .. "#" .. r.number,
            pr = r.repo .. "#" .. r.number,
            project = r.project,
            repo = r.repo,
            number = r.number,
            title = r.title,
            author = r.author,
            stage = if r.is_draft then "draft" else "ready",
            draft = if r.is_draft then "draft" else "",
            branch = r.head_ref,
            base = r.base_ref,
            head_sha = r.head_sha,
            milestone = r.milestone,
            labels = tags(r.labels),
            status = if r.board_status then r.board_status.name else nil,
            ci = ci,
            conflict = conflict,
            checks = checks_text(conflict, ci),
            review_status = if r.review_status then r.review_status.status else nil,
            run = if r.review then r.review.state else nil,
            run_id = if r.review then r.review.short_id else nil,
            review = if r.review then r.review.short_id .. " " .. r.review.state else "",
            updated = r.updated_at,
            url = r.url,
        })
    end
    return rows
end

local function when(r): string
    return r.posted_at or r.finished_at or r.started_at or r.queued_at
end

local function runs(_ctx)
    local rows = {}
    for _, r in vett.review.list({ limit = 100 }) do
        local comments = 0
        local lines, included = {}, {}
        if r.draft and r.draft.comments then
            comments = #r.draft.comments
            for _, c in r.draft.comments do
                local l = comment_line(c)
                table.insert(lines, l)
                if c.included ~= false then
                    table.insert(included, l)
                end
            end
        end
        table.insert(rows, {
            id = r.id,
            short_id = r.short_id,
            pr = r.repo .. "#" .. r.number,
            project = r.project,
            repo = r.repo,
            number = r.number,
            title = r.title,
            author = r.author,
            state = r.state,
            effort = r.effort,
            model = r.model,
            priority = r.priority or "normal",
            guide = if r.guide then r.guide.path else nil,
            verdict = if r.draft then r.draft.verdict else nil,
            summary = if r.draft then r.draft.summary else nil,
            draft_comments = tags(lines),
            included = tags(included),
            comments = comments,
            cost = r.cost_usd,
            reason = r.reason,
            note = r.reason or r.title,
            queued = r.queued_at,
            when = when(r),
            url = r.url,
        })
    end
    return rows
end

M.tabs = {
    reviews = {
        title = "Reviews",
        icon = "review",
        shortcut = "r",
        position = 30,
        key = "id",
        fields = {
            { key = "pr", kind = "text", text = true },
            { key = "project", kind = "text", text = true },
            { key = "repo", kind = "text" },
            { key = "number", kind = "number" },
            { key = "title", kind = "text", text = true },
            { key = "author", kind = "text", text = true, aliases = { "by" } },
            { key = "stage", kind = "enum", values = { "draft", "ready" }, is = true },
            { key = "draft", kind = "text", sortable = false },
            { key = "branch", kind = "text" },
            { key = "base", kind = "text" },
            { key = "head_sha", kind = "text", sortable = false },
            { key = "milestone", kind = "text" },
            { key = "labels", kind = "tags", aliases = { "label" } },
            { key = "status", kind = "text" },
            { key = "ci", kind = "enum", values = { "success", "failure", "pending", "none" } },
            { key = "conflict", kind = "bool" },
            { key = "checks", kind = "text", sortable = false },
            { key = "review_status", kind = "text" },
            {
                key = "run",
                kind = "enum",
                values = { "queued", "running", "drafted", "posted", "failed", "cancelled" },
            },
            { key = "run_id", kind = "text" },
            { key = "review", kind = "text", sortable = false },
            { key = "updated", kind = "time", aliases = { "age" } },
            { key = "url", kind = "text", sortable = false },
        },
        columns = {
            { key = "pr", title = "PR", width = 22 },
            { key = "title", title = "title" },
            { key = "status", title = "status", width = 12 },
            { key = "checks", title = "checks", width = 13 },
            { key = "author", title = "author", width = 14 },
            { key = "updated", title = "age", width = 5 },
            { key = "draft", title = "draft", width = 5 },
            { key = "review", title = "review", width = 18 },
        },
        rules = {
            { name = "ci_failing", label = "CI failing", tone = "danger", when = "ci:failure" },
            { name = "conflict", label = "Conflict", tone = "danger", when = "is:conflict" },
            { name = "drafted", label = "Draft to post", tone = "info", when = "run:drafted" },
            { name = "needs_review", label = "Needs review", tone = "warning", when = "no:run is:ready" },
        },
        source = requests,
        actions = {
            start = {
                label = "Start reviews",
                key = "s",
                rows = "many",
                confirm = "always",
                run = function(ctx)
                    local prs = each(ctx, function(r)
                        return { project = r.project, number = r.number }
                    end)
                    return vett.review.start(start_args(prs, given(ctx.args)))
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
                            milestone = if a.milestone == "" then nil else a.milestone,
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
                            add = words(a.add),
                            remove = words(a.remove),
                        })
                    end)
                end,
            },
        },
        refresh_on = { "review.*", "forge.*" },
        refresh_every = "90s",
    },
    review_runs = {
        title = "Review runs",
        icon = "agent",
        position = 31,
        parent = "reviews",
        key = "id",
        fields = {
            { key = "short_id", kind = "text" },
            { key = "pr", kind = "text", text = true },
            { key = "project", kind = "text", text = true },
            { key = "repo", kind = "text" },
            { key = "number", kind = "number" },
            { key = "title", kind = "text", text = true },
            { key = "author", kind = "text", aliases = { "by" } },
            {
                key = "state",
                kind = "enum",
                values = { "queued", "running", "drafted", "posted", "failed", "cancelled" },
                is = true,
            },
            { key = "effort", kind = "text" },
            { key = "model", kind = "text" },
            { key = "priority", kind = "enum", values = { "urgent", "high", "normal", "low" } },
            { key = "guide", kind = "text" },
            { key = "verdict", kind = "text" },
            { key = "comments", kind = "number" },
            { key = "summary", kind = "text", text = true, sortable = false },
            { key = "draft_comments", kind = "tags" },
            { key = "included", kind = "tags" },
            { key = "cost", kind = "number" },
            { key = "reason", kind = "text", text = true },
            { key = "note", kind = "text", sortable = false },
            { key = "queued", kind = "time" },
            { key = "when", kind = "time", aliases = { "age" } },
            { key = "url", kind = "text", sortable = false },
        },
        columns = {
            { key = "short_id", title = "id", width = 8 },
            { key = "pr", title = "PR", width = 22 },
            { key = "state", title = "state", width = 9 },
            { key = "effort", title = "effort", width = 6 },
            { key = "guide", title = "guide", width = 16 },
            { key = "when", title = "age", width = 5 },
            { key = "cost", title = "cost", width = 6 },
            { key = "note", title = "title / reason" },
        },
        rules = {
            { name = "failed", label = "Failed", tone = "danger", when = "is:failed" },
            { name = "drafted", label = "Ready to post", tone = "info", when = "is:drafted" },
            { name = "running", label = "Running", tone = "warning", when = "is:running" },
        },
        source = runs,
        actions = {
            post = {
                label = "Post",
                key = "P",
                rows = "many",
                run = function(ctx)
                    local a = ctx.args or {}
                    return each(ctx, function(r)
                        return vett.review.post({ key = r.id, allow_stale = a.allow_stale })
                    end)
                end,
            },
            cancel = {
                label = "Cancel",
                key = "c",
                rows = "many",
                run = function(ctx)
                    local a = ctx.args or {}
                    return each(ctx, function(r)
                        return vett.review.cancel({ key = r.id, reason = a.reason })
                    end)
                end,
            },
            delete = {
                label = "Delete",
                key = "D",
                rows = "many",
                run = function(ctx)
                    return each(ctx, function(r)
                        return vett.review.delete({ key = r.id })
                    end)
                end,
            },
            -- The draft editor's save: verdict, summary and which comments are included
            -- (`include`: the comment lines, as in `draft_comments`).
            edit_draft = {
                label = "Save draft",
                key = "w",
                rows = "one",
                run = function(ctx)
                    local a, r = given(ctx.args), ctx.rows[1]
                    local run = vett.review.get({ key = r.id })
                    local d = run.draft or { verdict = "approve", summary = "", comments = {} }
                    local keep = nil
                    if a.include ~= nil then
                        keep = {}
                        for _, l in words(a.include) or {} do
                            keep[l] = true
                        end
                    end
                    local comments = {}
                    for _, c in d.comments or {} do
                        local included = c.included ~= false
                        if keep then
                            included = keep[comment_line(c)] == true
                        end
                        table.insert(comments, {
                            path = c.path,
                            line = c.line,
                            side = c.side,
                            body = c.body,
                            severity = c.severity,
                            included = included,
                        })
                    end
                    return vett.review.edit_draft({
                        key = r.id,
                        verdict = a.verdict or d.verdict,
                        summary = if (ctx.args or {}).summary ~= nil then ctx.args.summary else d.summary,
                        -- An empty Luau table would cross as a map; omitted means none.
                        comments = if #comments > 0 then comments else nil,
                    })
                end,
            },
            retry = {
                label = "Retry",
                key = "R",
                rows = "many",
                confirm = "always",
                run = function(ctx)
                    local a = given(ctx.args)
                    local prs = each(ctx, function(r)
                        return { project = r.project, number = r.number }
                    end)
                    a.effort = a.effort or ctx.rows[1].effort
                    return vett.review.start(start_args(prs, a))
                end,
            },
        },
        refresh_on = { "review.*" },
    },
}

M.commands = {
    -- `vett run start_reviews '{"prs":[{"project":"vett","number":12}]}'`, or `pending = true`.
    start_reviews = {
        run = function(args)
            local a = args or {}
            local req = start_args(a.prs, a)
            req.pending = a.pending
            req.older_than_secs = a.older_than_secs
            req.project = a.project
            return vett.review.start(req)
        end,
    },
    -- Which review guide a project uses: `{project, path}` or `{project, never = true}`.
    set_review_guide = {
        run = function(args)
            local a = args or {}
            local choice = if a.never then { mode = "never" } else { mode = "always", path = a.path }
            return vett.review.set_guide({ project = a.project, choice = choice })
        end,
    },
    forget_review_guide = {
        run = function(args)
            return vett.review.forget_guide({ project = (args or {}).project })
        end,
    },
}

return M
