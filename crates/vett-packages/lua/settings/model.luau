--!strict
-- Every setting, globally and in each registered project, with its value and where the
-- value comes from.

local M = {}

local function show(v: any): string
    if v == nil then
        return ""
    end
    if type(v) == "table" then
        local parts = {}
        for _, x in v do
            table.insert(parts, tostring(x))
        end
        return table.concat(parts, ", ")
    end
    return tostring(v)
end

-- A value typed into a form (text) as the setting's kind takes it: `true`/`false` (or
-- on/off) for a bool, a number for an int, a list for files and names.
local function coerce(kind: string?, v: any): any
    if type(v) ~= "string" then
        return v
    end
    if kind == "bool" then
        local l = string.lower(v)
        if l == "true" or l == "on" or l == "yes" then
            return true
        elseif l == "false" or l == "off" or l == "no" then
            return false
        end
    elseif kind == "int" then
        return tonumber(v) or v
    elseif kind == "files" or kind == "names" then
        local out = {}
        for w in string.gmatch(v, "[^,%s]+") do
            table.insert(out, (string.gsub(w, "^@", "")))
        end
        return out
    end
    return v
end

local function tags(list: { string }?): { string }?
    if list == nil or #list == 0 then
        return nil
    end
    return list
end

local function add(rows, list, project: string?)
    local scope = project or "global"
    for _, s in list.settings do
        table.insert(rows, {
            id = scope .. ":" .. s.key,
            project = project,
            scope = scope,
            key = s.key,
            section = s.section,
            kind = s.kind,
            value = show(s.value),
            source = s.source,
            inherited = show(s.inherited),
            inherited_source = s.inherited_source,
            default = show(s.default),
            choices = tags(s.choices),
            -- Set in this scope itself, not inherited.
            set = if project then s.source == "project" else s.source == "global",
            changed = show(s.value) ~= show(s.default),
            description = s.description,
        })
    end
end

local function source(_ctx)
    local rows = {}
    add(rows, vett.setting.list({}), nil)
    for _, p in vett.project.list() do
        add(rows, vett.setting.list({ project = p.name }), p.name)
    end
    return rows
end

M.tabs = {
    settings = {
        title = "Settings",
        icon = "settings",
        shortcut = ",",
        position = 100,
        key = "id",
        fields = {
            { key = "project", kind = "text" },
            { key = "scope", kind = "text", text = true },
            { key = "key", kind = "text", text = true },
            { key = "section", kind = "text", text = true },
            { key = "kind", kind = "text" },
            { key = "value", kind = "text", text = true },
            { key = "source", kind = "enum", values = { "system", "global", "project" } },
            { key = "inherited", kind = "text" },
            { key = "inherited_source", kind = "enum", values = { "system", "global", "project" } },
            { key = "default", kind = "text" },
            { key = "choices", kind = "tags" },
            { key = "set", kind = "bool" },
            { key = "changed", kind = "bool" },
            { key = "description", kind = "text", text = true, sortable = false },
        },
        columns = {
            { key = "section", title = "section", width = 12 },
            { key = "key", title = "setting" },
            { key = "value", title = "value" },
            { key = "source", title = "from", width = 10 },
            { key = "scope", title = "scope", width = 12 },
        },
        rules = {
            { name = "changed", label = "Changed", tone = "info", when = "is:changed" },
        },
        source = source,
        actions = {
            set = {
                label = "Set",
                key = "enter",
                rows = "one",
                run = function(ctx)
                    local a, r = ctx.args or {}, ctx.rows[1]
                    return vett.setting.set({ key = r.key, value = coerce(r.kind, a.value), project = r.project })
                end,
            },
            reset = {
                label = "Reset to inherited",
                key = "x",
                rows = "one",
                run = function(ctx)
                    local r = ctx.rows[1]
                    return vett.setting.unset({ key = r.key, project = r.project })
                end,
            },
        },
        refresh_on = { "project.*" },
    },
}

return M
