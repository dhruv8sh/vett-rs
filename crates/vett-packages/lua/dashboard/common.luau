--!strict
-- The dashboard views' shared logic: projects with their work and cost, a summary line,
-- the project detail, the new-task wizard and keys.

local ui = require("./ui")

local M = {}

local PRIORITIES = { "normal", "urgent", "high", "low" }

local function money(v: any): string
    local n = ui.v(v)
    if type(n) ~= "number" then
        return "$0.00"
    end
    return string.format("$%.2f", n)
end

local function total(model, key: string): number
    local n = 0
    for _, r in model.rows or {} do
        local v = ui.v(r[key])
        if type(v) == "number" then
            n += v
        end
    end
    return n
end

function M.summary(model): any
    local spans: { any } = {
        { text = string.format("%d projects", model.shown or 0), bold = true },
    }
    local function part(label: string, n: number, tone: string?)
        table.insert(spans, { text = "  ·  ", dim = true })
        table.insert(spans, { text = string.format("%s %s", label, if math.floor(n) == n then string.format("%d", n) else string.format("%.2f", n)), tone = if n > 0 then tone else nil, dim = n == 0 })
    end
    part("tasks", total(model, "tasks"), "info")
    part("builds", total(model, "builds"), "warning")
    part("reviewing", total(model, "reviews_running"), "warning")
    part("queued reviews", total(model, "reviews_queued"), "info")
    part("drafts to post", total(model, "drafts"), "info")
    table.insert(spans, { text = "  ·  ", dim = true })
    table.insert(spans, { text = string.format("today $%.2f", total(model, "cost_today")), bold = true })
    if #(model.focus or {}) > 0 then
        table.insert(spans, { text = "  ·  focus: " .. table.concat(model.focus, ", "), tone = "info" })
    end
    return ui.spans(spans)
end

function M.detail(model): any
    local r = model.focused
    if r == nil then
        return ui.block("Project", ui.nothing("no projects registered: vett project add <path>"))
    end
    local focused = false
    for _, f in model.focus or {} do
        if string.lower(f) == string.lower(ui.s(r.project)) then
            focused = true
        end
    end
    local focus = if focused then "focused" elseif #(model.focus or {}) == 0 then "all shown" else "hidden by focus"
    return ui.block(
        "Project: " .. ui.s(r.project),
        ui.col({
            ui.kv({
                { "repo", ui.s(r.repo) },
                { "root", ui.s(r.root) },
                { "branch", ui.s(r.branch) },
                { "focus", focus, if focused then "info" else nil },
                { "tasks", ui.s(r.tasks) },
                { "builds", ui.s(r.builds), if (ui.v(r.builds) or 0) > 0 then "warning" else nil },
                { "reviews", string.format("%s running, %s queued", ui.s(r.reviews_running), ui.s(r.reviews_queued)) },
                { "drafts", ui.s(r.drafts), if (ui.v(r.drafts) or 0) > 0 then "info" else nil },
                { "cost", string.format("%s today · %s this week", money(r.cost_today), money(r.cost_week)) },
            }),
            ui.text("n new task · t terminal · c editor · D remove · P focus projects", "muted"),
        }, { ui.fill(), ui.len(1) })
    )
end

function M.wizard(model, state): any
    local r = model.focused
    if r == nil or state.mode ~= "new_task" then
        return nil
    end
    return ui.block("New task in " .. ui.s(r.project), ui.form("new_task", {
        ui.field("name", "name", "text", { required = true }),
        ui.field("priority", "priority", "select", { options = PRIORITIES, value = "normal" }),
        ui.field("base", "base (empty: default branch, auto: the agent picks)", "text"),
        ui.field("issue", "issue #", "text"),
    }, "Create", "task"))
end

function M.render(model, state, surface: string): any
    return ui.page({
        header = M.summary(model),
        main = ui.block(ui.title(model), ui.tbl(nil, "no projects registered: vett project add <path>")),
        detail = if state.detail then M.detail(model) else nil,
        ratio = 0.55,
        wizard = M.wizard(model, state),
        wizard_height = if surface == "gui" then 14 else 8,
    })
end

local function at_root(kind: string)
    return ui.on_row("project", function(_m, _s, r)
        if ui.s(r.root) == "" then
            return { notify = "no root known for " .. ui.s(r.project) }
        end
        return { launch = { kind = kind, path = ui.s(r.root) } }
    end)
end

function M.keys(_surface: string): any
    return {
        enter = {
            help = "inspect the project and its actions",
            run = function(_m, state)
                return { state = ui.set(state, { detail = not state.detail }) }
            end,
        },
        esc = ui.esc_key(),
        n = {
            help = "new task in the project",
            run = ui.on_row("project", function(_m, state, _r)
                return ui.open(state, "new_task", { priority = "normal" })
            end),
        },
        t = { help = "terminal in the project", run = at_root("terminal") },
        c = { help = "open the project in the editor", run = at_root("editor") },
        D = {
            help = "remove the project from vett (asks first)",
            run = ui.on_row("project", function(_m, _s, r)
                return { action = "remove", rows = { r.id } }
            end),
        },
    }
end

return M
