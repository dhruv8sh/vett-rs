--!strict
-- Builds: the queue (queued and running) and recent finished builds.

local M = {}

-- Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
local function days_from_civil(y: number, m: number, d: number): number
    y = if m <= 2 then y - 1 else y
    local era = (if y >= 0 then y else y - 399) // 400
    local yoe = y - era * 400
    local mp = (m + 9) % 12
    local doy = (153 * mp + 2) // 5 + d - 1
    local doe = yoe * 365 + yoe // 4 - yoe // 100 + doy
    return era * 146097 + doe - 719468
end

-- Milliseconds since the epoch of an RFC 3339 time, or nil.
local function ms(t: string?): number?
    if t == nil then
        return nil
    end
    local y, mo, d, h, mi, s, rest = string.match(t, "^(%d+)-(%d+)-(%d+)T(%d+):(%d+):(%d+)(.*)$")
    if y == nil then
        return nil
    end
    local frac = string.match(rest, "^%.(%d+)") or ""
    local fms = if frac == "" then 0 else tonumber(string.sub(frac .. "00", 1, 3)) or 0
    local offset = 0
    local sign, oh, om = string.match(rest, "([%+%-])(%d%d):(%d%d)$")
    if sign then
        offset = (tonumber(oh) * 60 + tonumber(om)) * 60 * (if sign == "+" then 1 else -1)
    end
    local days = days_from_civil(tonumber(y), tonumber(mo), tonumber(d))
    local secs = days * 86400 + tonumber(h) * 3600 + tonumber(mi) * 60 + tonumber(s) - offset
    return secs * 1000 + fms
end

-- Where the build runs: its remote, else local.
local function where_text(b): string
    if b.ran_on then
        return b.ran_on
    end
    if b.target then
        return b.target
    end
    return "local"
end

-- Why it waits, why it fell back, or why it ended.
local function note(b): string?
    return b.waiting or b.fallback or b.reason
end

local function source(_ctx)
    local rows = {}
    for _, b in vett.build.list({ all = true, limit = 200 }) do
        local started, finished = ms(b.started_at), ms(b.finished_at)
        local took = nil
        if started and finished and finished >= started then
            took = finished - started
        end
        table.insert(rows, {
            id = b.id,
            short_id = b.short_id,
            state = b.state,
            active = b.state == "queued" or b.state == "running",
            project = b.project,
            task = b.task,
            command = b.command,
            cwd = b.cwd,
            where = where_text(b),
            priority = b.priority,
            requested_by = b.requested_by,
            exit_code = b.exit_code,
            queued = b.queued_at,
            started = b.started_at,
            finished = b.finished_at,
            when = b.finished_at or b.started_at or b.queued_at,
            took = took,
            note = note(b),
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
    builds = {
        title = "Builds",
        icon = "build",
        shortcut = "b",
        position = 40,
        key = "id",
        fields = {
            { key = "short_id", kind = "text" },
            {
                key = "state",
                kind = "enum",
                values = { "queued", "running", "succeeded", "failed", "cancelled" },
                is = true,
            },
            { key = "active", kind = "bool" },
            { key = "project", kind = "text", text = true },
            { key = "task", kind = "text" },
            { key = "command", kind = "text", text = true },
            { key = "cwd", kind = "text" },
            { key = "where", kind = "text", text = true },
            { key = "priority", kind = "text" },
            { key = "requested_by", kind = "text", aliases = { "by" } },
            { key = "exit_code", kind = "number" },
            { key = "queued", kind = "time" },
            { key = "started", kind = "time" },
            { key = "finished", kind = "time" },
            { key = "when", kind = "time", aliases = { "age" } },
            { key = "took", kind = "duration" },
            { key = "note", kind = "text", text = true },
        },
        columns = {
            { key = "short_id", title = "id", width = 8 },
            { key = "state", title = "state", width = 12 },
            { key = "project", title = "project", width = 14 },
            { key = "where", title = "where", width = 12 },
            { key = "command", title = "command" },
            { key = "when", title = "age", width = 5 },
            { key = "note", title = "note" },
        },
        rules = {
            { name = "failed", label = "Failed", tone = "danger", when = "is:failed" },
            { name = "running", label = "Running", tone = "warning", when = "is:running" },
            { name = "queued", label = "Queued", tone = "info", when = "is:queued" },
        },
        source = source,
        actions = {
            cancel = {
                label = "Cancel",
                key = "c",
                rows = "many",
                run = function(ctx)
                    local a = ctx.args or {}
                    local reason = if a.reason == "" then nil else a.reason
                    return each(ctx, function(r)
                        return vett.build.cancel({ key = r.id, reason = reason })
                    end)
                end,
            },
            rerun = {
                label = "Run again",
                key = "R",
                rows = "many",
                confirm = "always",
                run = function(ctx)
                    return each(ctx, function(r)
                        return vett.build.submit({
                            command = r.command,
                            cwd = r.cwd,
                            priority = r.priority,
                            task = r.task,
                        })
                    end)
                end,
            },
            fetch = {
                label = "Fetch files",
                key = "f",
                rows = "one",
                run = function(ctx)
                    local a, r = ctx.args or {}, ctx.rows[1]
                    local paths = a.paths
                    if type(paths) == "string" then
                        local list = {}
                        for w in string.gmatch(paths, "[^,%s]+") do
                            table.insert(list, w)
                        end
                        paths = list
                    end
                    return vett.build.fetch({
                        key = r.id,
                        destination = a.destination,
                        paths = paths,
                    })
                end,
            },
        },
        refresh_on = { "build.*" },
    },
}

M.commands = {
    -- `vett run submit_build '{"command":"cargo test","cwd":"/src/app"}'`.
    submit_build = {
        run = function(args)
            local a = args or {}
            return vett.build.submit({
                command = a.command,
                cwd = a.cwd,
                priority = a.priority,
                task = a.task,
                remote = a.remote,
                ["local"] = a["local"],
            })
        end,
    },
}

return M
