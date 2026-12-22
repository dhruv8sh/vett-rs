--!strict
-- The settings desktop views: layout, detail pane, wizards, keys and toolbar.
-- per value kind, and keys.

local ui = require("@ui")

local M = {}

-- `section` of a setting, and its title, in order.
M.SECTIONS = {
    { "context", "Context files" },
    { "agents", "Agents" },
    { "apps", "Apps" },
    { "toggles", "Toggles" },
    { "reviews", "Reviews" },
    { "notifications", "Notifications" },
    { "cost", "Cost" },
    { "ui", "Interface" },
}

-- The query showing section `i` (0: every section) of `scope`.
function M.query(section: number, scope: string): string
    local parts = { "scope:" .. scope }
    local s = M.SECTIONS[section]
    if s then
        table.insert(parts, 1, "section:" .. s[1])
    end
    return table.concat(parts, " ")
end

local function scope_label(scope: string): string
    return if scope == "global" then "Global" else "Project " .. scope
end

-- Every scope the rows have: global first.
local function scopes(model, state): { string }
    local out, seen = { "global" }, { global = true }
    for _, p in state.projects or {} do
        if not seen[p] then
            seen[p] = true
            table.insert(out, p)
        end
    end
    for _, r in model.rows or {} do
        local s = ui.s(r.scope)
        if s ~= "" and not seen[s] then
            seen[s] = true
            table.insert(out, s)
        end
    end
    for _, p in model.focus or {} do
        if not seen[p] then
            seen[p] = true
            table.insert(out, p)
        end
    end
    return out
end

-- A value as the old view showed it.
function M.show(r): string
    local v = ui.s(r.value)
    local kind = ui.s(r.kind)
    if v == "" then
        if kind == "files" or kind == "names" then
            return "(none)"
        elseif kind == "text" or kind == "command" then
            return "(agent default)"
        end
        return "(unset)"
    elseif v == "true" then
        return "on"
    elseif v == "false" then
        return "off"
    end
    return v
end

-- The source badge: project, global or default.
local function source_tone(s: string): string?
    if s == "project" then
        return "success"
    elseif s == "global" then
        return "info"
    end
    return "muted"
end

function M.detail(r): any
    if r == nil then
        return ui.block("Setting", ui.nothing("no setting selected"))
    end
    local src = ui.s(r.source)
    return ui.block(
        ui.s(r.key),
        ui.col({
            ui.kv({
                { "value", M.show(r), if ui.v(r.changed) then "info" else nil },
                { "from", if src == "" then "default" else src, source_tone(src) },
                { "section", ui.s(r.section) },
                { "kind", ui.s(r.kind) },
                { "choices", ui.s(r.choices) },
                { "inherited", ui.s(r.inherited) },
                { "inherited from", ui.s(r.inherited_source) },
                { "default", ui.s(r.default) },
                { "scope", scope_label(ui.s(r.scope)) },
            }),
            ui.text(ui.s(r.description), "muted", { wrap = true }),
        }, { ui.len(10), ui.fill() })
    )
end

-- The editor for the focused setting, by its kind.
function M.wizard(model, state): any
    local r = model.focused
    if state.mode ~= "edit" or r == nil then
        return nil
    end
    local kind = ui.s(r.kind)
    local key = ui.s(r.key)
    local field
    if kind == "enum" then
        field = ui.field("value", key, "select", { options = ui.v(r.choices) or {}, value = ui.s(r.value) })
    elseif kind == "files" or kind == "names" then
        field = ui.field("value", key .. " (in order, comma separated; @ prefixes are dropped)", "text", { value = ui.s(r.value) })
    elseif kind == "bool" then
        field = ui.field("value", key, "select", { options = { "true", "false" }, value = ui.s(r.value) })
    else
        field = ui.field("value", string.format("%s (%s)", key, kind), "text", { value = ui.s(r.value) })
    end
    return ui.block(
        string.format("%s — %s", key, scope_label(ui.s(r.scope))),
        ui.form("edit", { field }, "Save", "set"),
        "info"
    )
end

function M.render(model, state, surface: string): any
    local section = state.section or 0
    local scope = state.scope or "global"
    local function go(i: number): any
        return { state = ui.set(state, { section = i }), query = M.query(i, scope) }
    end
    local items: { any } = { { text = "All", id = "", effect = go(0) } }
    for i, s in M.SECTIONS do
        table.insert(items, { text = s[2], id = s[1], effect = go(i) })
    end
    local sections = ui.block(scope_label(scope), ui.list(items, section + 1))
    local s = M.SECTIONS[section]
    local title = if s then s[2] else "Settings"
    if model.query ~= "" and model.query ~= M.query(section, scope) then
        title = "Settings · " .. model.query
    end
    local main = ui.with_sidebar(
        sections,
        ui.block(string.format("%s (%d)", title, model.shown or 0), ui.tbl({ "key", "value", "source", "scope" }, "no setting matches", nil, { align = "left" })),
        { width = if surface == "gui" then 180 else 20 }
    )
    return ui.page({
        header = ui.counts(model, { { "changed", "Changed", "info" } }),
        main = main,
        actions = M.actions(model, state),
        detail = if state.detail then M.detail(model.focused) else nil,
        wizard = M.wizard(model, state),
    })
end

local function goto_section(by: number)
    return function(_model, state)
        local n = #M.SECTIONS + 1
        local section = ((state.section or 0) + by) % n
        return {
            state = ui.set(state, { section = section }),
            query = M.query(section, state.scope or "global"),
        }
    end
end

-- Switches to the next scope: global, then each project.
local function next_scope(model, state): any
    local all = scopes(model, state)
    local at = table.find(all, state.scope or "global") or 1
    local scope = all[(at % #all) + 1]
    return {
        state = ui.set(state, { scope = scope, projects = all }),
        query = M.query(state.section or 0, scope),
    }
end

function M.keys(_surface: string): any
    return {
        h = { short = "prev", help = "show the previous section", run = goto_section(-1) },
        left = { short = "prev", help = "show the previous section", run = goto_section(-1) },
        l = { short = "next", help = "show the next section", run = goto_section(1) },
        right = { short = "next", help = "show the next section", run = goto_section(1) },
        enter = {
            scope = "item",
            short = "edit",
            help = "edit the setting: a toggle flips, a choice opens a picker, text and files an input",
            run = ui.on_row("setting", function(_model, state, r)
                if ui.s(r.kind) == "bool" then
                    local on = ui.s(r.value) == "true"
                    return { action = "set", rows = { r.id }, args = { value = if on then "false" else "true" } }
                end
                return ui.open(state, "edit", { value = ui.s(r.value) })
            end),
        },
        i = {
            scope = "item",
            short = "about",
            help = "show what the setting does",
            run = function(_model, state)
                return { state = ui.set(state, { detail = not state.detail }) }
            end,
        },
        x = {
            scope = "item",
            short = "reset",
            help = "reset the setting to its inherited value (project → global → system)",
            run = ui.on_row("setting", function(_model, _state, r)
                return { action = "reset", rows = { r.id } }
            end),
        },
        s = {
            short = "scope",
            help = "switch the scope: global, or a project's own settings",
            run = next_scope,
        },
        esc = ui.esc_key(),
    }
end

-- The tab's own actions, above the page.
function M.toolbar(model, state): any
    return ui.toolbar({ { type = "button", label = "Scope: " .. scope_label(state.scope or "global"), effect = next_scope(model, state) } })
end

-- What the highlighted setting can do.
function M.actions(model, state): any
    local buttons: { any } = {}
    local r = model.focused
    if r then
        table.insert(buttons, { type = "button", variant = "primary", label = "Edit…", effect = ui.open(state, "edit", { value = ui.s(r.value) }) })
        table.insert(buttons, { type = "button", label = "Reset", effect = { action = "reset", rows = { r.id } } })
    end
    return ui.toolbar(buttons)
end

return M
