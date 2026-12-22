--!strict
-- The builds desktop views: layout, detail pane, wizards, keys and toolbar.

local ui = require("@ui")

local M = {}

local RULES = {
    { "failed", "Failed", "danger" },
    { "running", "Running", "warning" },
    { "queued", "Queued", "info" },
}

function M.state_tone(s: string): string?
    if s == "failed" then
        return "danger"
    elseif s == "running" then
        return "warning"
    elseif s == "queued" then
        return "info"
    elseif s == "succeeded" then
        return "success"
    elseif s == "cancelled" then
        return "muted"
    end
    return nil
end

local function duration(ms: number?): string
    if ms == nil then
        return ""
    end
    local s = ms // 1000
    if ms < 1000 then
        return string.format("%dms", ms)
    elseif ms < 60000 then
        return string.format("%d.%ds", s, (ms % 1000) // 100)
    elseif ms < 3600000 then
        return string.format("%dm %02ds", s // 60, s % 60)
    end
    return string.format("%dh %02dm", s // 3600, (s % 3600) // 60)
end

function M.active(r): boolean
    local s = ui.s(r.state)
    return s == "queued" or s == "running"
end

function M.is_local(r): boolean
    return ui.s(r.where) == "local"
end

function M.detail(r): any
    if r == nil then
        return ui.block("Build", ui.nothing("no build selected"))
    end
    local state = ui.s(r.state)
    local st = state
    if not ui.empty(r.exit_code) then
        st = st .. " (exit " .. ui.s(r.exit_code) .. ")"
    end
    return ui.block(
        string.format("Build %s (%s)", ui.s(r.short_id), state),
        ui.col({
            ui.block("command", ui.scroll(ui.text(ui.s(r.command), nil, { wrap = true })), nil),
            ui.kv({
                { "project", ui.s(r.project) },
                { "task", ui.s(r.task) },
                { "state", st, M.state_tone(state) },
                { "on", ui.s(r.where) },
                { "cwd", ui.s(r.cwd) },
                { "priority", ui.s(r.priority) },
                { "by", ui.s(r.requested_by) },
                { "queued", ui.s(r.queued) },
                { "started", ui.s(r.started) },
                { "finished", ui.s(r.finished) },
                { "took", duration(ui.v(r.took)) },
                { "note", ui.s(r.note), if state == "failed" then "danger" else "muted" },
            }),
        }, { ui.len(5), ui.fill() })
    )
end

function M.wizard(model, state): any
    local r = model.focused
    if r == nil then
        return nil
    end
    if state.mode == "cancel" then
        return ui.block("Cancel build " .. ui.s(r.short_id) .. "?", ui.form("cancel", {
            ui.field("reason", "reason (optional)", "text"),
        }, "Cancel build", "cancel"), "warning")
    elseif state.mode == "fetch" then
        return ui.block("Fetch files from build " .. ui.s(r.short_id), ui.form("fetch", {
            ui.field("destination", "destination directory", "text", { value = ui.s(r.cwd), required = true }),
            ui.field("paths", "paths (space separated, relative to the build's cwd)", "text", { required = true }),
        }, "Fetch", "fetch"))
    end
    return nil
end

function M.render(model, state, surface: string): any
    return ui.page({
        header = ui.counts(model, RULES),
        main = ui.block(ui.title(model, if model.query ~= "" then model.query else nil), ui.tbl(nil, "no builds", nil, { align = "left" })),
        actions = M.actions(model, state),
        detail = if state.detail then M.detail(model.focused) else nil,
        wizard = M.wizard(model, state),
    })
end

function M.keys(_surface: string): any
    return {
        enter = {
            scope = "item",
            short = "inspect",
            help = "show or hide the build's details and actions",
            run = function(_m, state)
                return { state = ui.set(state, { detail = not state.detail }) }
            end,
        },
        esc = ui.esc_key(),
        c = {
            scope = "item",
            short = "cancel",
            help = "cancel the build (asks first)",
            run = ui.on_row("build", function(_m, state, r)
                if not M.active(r) then
                    return { notify = string.format("build %s already %s", ui.s(r.short_id), ui.s(r.state)) }
                end
                return ui.open(state, "cancel", {})
            end),
        },
        R = ui.action_key("run the build again (asks first)", "rerun", nil, "rerun"),
        f = {
            scope = "item",
            short = "fetch",
            help = "fetch files from a remote build",
            run = ui.on_row("build", function(_m, state, r)
                if M.is_local(r) then
                    return { notify = string.format("build %s ran locally; its files are already here", ui.s(r.short_id)) }
                elseif ui.s(r.state) ~= "succeeded" then
                    return { notify = string.format("build %s is %s; only a succeeded remote build can be fetched from", ui.s(r.short_id), ui.s(r.state)) }
                end
                return ui.open(state, "fetch", { destination = ui.s(r.cwd) })
            end),
        },
        t = {
            scope = "item",
            short = "terminal",
            help = "open a terminal in the build's directory (local builds)",
            run = ui.on_row("build", function(_m, _s, r)
                if not M.is_local(r) or ui.empty(r.cwd) then
                    return { notify = "build " .. ui.s(r.short_id) .. " did not run here" }
                end
                return { launch = { kind = "terminal", path = ui.s(r.cwd) } }
            end),
        },
        y = {
            scope = "item",
            short = "copy",
            help = "copy the build's command",
            run = ui.on_row("build", function(_m, _s, r)
                return { copy = ui.s(r.command) }
            end),
        },
    }
end

-- What the highlighted build can do.
function M.actions(model, state): any
    local r = model.focused
    local items: { any } = {}
    if r then
        if M.active(r) then
            table.insert(items, { type = "button", label = "Cancel", effect = { state = ui.set(state, { mode = "cancel" }) } })
        end
        table.insert(items, { type = "button", variant = "primary", label = "Run again", effect = { action = "rerun", rows = { r.id } } })
        if not M.is_local(r) and ui.s(r.state) == "succeeded" then
            table.insert(items, { type = "button", label = "Fetch files", effect = { state = ui.set(state, { mode = "fetch" }) } })
        end
        if M.is_local(r) and not ui.empty(r.cwd) then
            table.insert(items, { type = "button", label = "Terminal", effect = { launch = { kind = "terminal", path = ui.s(r.cwd) } } })
        end
        table.insert(items, { type = "button", label = "Copy command", effect = { copy = ui.s(r.command) } })
    end
    return ui.toolbar(items)
end

return M
