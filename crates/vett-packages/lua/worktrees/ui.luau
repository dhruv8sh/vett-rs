--!strict
-- Widget, cell and view-state helpers for this package's views. Packages cannot require
-- each other, so every first-party package carries an identical copy of this file.
--
-- Conventions (all first-party views):
-- - A wizard is a view state: `state.mode = "<form id>"` while its form shows; the open key
--   returns `M.open(state, id, prefill)`, `esc` returns `M.close(state)`.
-- - A detail pane is `state.detail = true`, toggled by `enter`.

local M = {}

-- ---------------------------------------------------------------- cells

-- A cell's plain value: strings, numbers and booleans as themselves, a timestamp as its
-- RFC 3339 text, a link as its label, a badge as its text, a list as a list of plain values.
function M.v(cell: any): any
    if cell == nil or type(cell) ~= "table" then
        return cell
    end
    local t, v = cell.type, cell.value
    if t == nil then
        return cell
    elseif t == "null" then
        return nil
    elseif t == "link" then
        return v and v.label
    elseif t == "badge" then
        return v and v.text
    elseif t == "list" then
        local out = {}
        for _, c in v or {} do
            table.insert(out, M.v(c))
        end
        return out
    end
    return v
end

-- A cell as text ("" when empty).
function M.s(cell: any): string
    local v = M.v(cell)
    if v == nil then
        return ""
    elseif type(v) == "boolean" then
        return if v then "yes" else "no"
    elseif type(v) == "table" then
        local parts = {}
        for _, x in v do
            table.insert(parts, tostring(x))
        end
        return table.concat(parts, ", ")
    elseif type(v) == "number" and v == math.floor(v) then
        return string.format("%d", v)
    end
    return tostring(v)
end

-- A cell's link target, if it is a link.
function M.uri(cell: any): string?
    if type(cell) == "table" and cell.type == "link" and cell.value then
        return cell.value.uri
    end
    return nil
end

-- A badge cell's tone (`neutral` has none).
function M.tone_of(cell: any): string?
    if type(cell) == "table" and cell.type == "badge" and cell.value then
        local t = cell.value.tone
        if t == "neutral" then
            return nil
        end
        return t
    end
    return nil
end

-- Whether a cell is empty (nil, null, "" or an empty list).
function M.empty(cell: any): boolean
    local v = M.v(cell)
    return v == nil or v == "" or (type(v) == "table" and next(v) == nil)
end

-- ---------------------------------------------------------------- state

-- A copy of `state` with `patch` laid over it; keys in `clear` are removed.
function M.set(state: any, patch: any?, clear: { string }?): any
    local out = {}
    for k, v in state or {} do
        if k ~= "forms" then
            out[k] = v
        end
    end
    for k, v in patch or {} do
        out[k] = v
    end
    for _, k in clear or {} do
        out[k] = nil
    end
    return out
end

-- Opens wizard `id`: shows its form, prefilled with `values`.
function M.open(state: any, id: string, values: any?, extra: any?): any
    local patch = { mode = id }
    for k, v in extra or {} do
        patch[k] = v
    end
    -- Only strings, booleans and string lists are form values.
    local vals = {}
    for k, v in values or {} do
        if type(v) == "string" or type(v) == "boolean" or type(v) == "table" then
            vals[k] = v
        elseif type(v) == "number" then
            vals[k] = M.s(v)
        end
    end
    return { state = M.set(state, patch), form = { id = id, values = vals } }
end

-- Closes any wizard (and the detail pane).
function M.close(state: any): any
    return { state = M.set(state, nil, { "mode", "detail", "ctx" }) }
end

-- The values typed in form `id` so far.
function M.values(state: any, id: string): any
    local f = state and state.forms
    return (f and f[id]) or {}
end

-- ---------------------------------------------------------------- widgets

function M.text(text: string, tone: string?, opts: any?): any
    local w = { type = "text", text = text, tone = tone }
    for k, v in opts or {} do
        w[k] = v
    end
    return w
end

function M.spans(spans: { any }): any
    return { type = "spans", spans = spans }
end

function M.badge(text: string, tone: string?): any
    return { type = "badge", text = text, tone = tone }
end

-- `pairs`: a list of `{ key, value, tone? }` (or `{ "key", "value", "tone" }`); empty
-- values are dropped.
function M.kv(pairs: { any }): any
    local out = {}
    for _, p in pairs do
        local key = p.key or p[1]
        local value = p.value or p[2]
        local tone = p.tone or p[3]
        if value ~= nil and value ~= "" then
            table.insert(out, { key = key, value = tostring(value), tone = tone })
        end
    end
    return { type = "kv", pairs = out }
end

function M.block(title: string?, child: any, tone: string?): any
    return { type = "block", title = title, child = child, tone = tone }
end

function M.col(children: { any }, sizes: { any }?): any
    return { type = "col", children = children, sizes = sizes }
end

function M.row(children: { any }, sizes: { any }?): any
    return { type = "row", children = children, sizes = sizes }
end

function M.split(dir: string, ratio: number, a: any, b: any): any
    return { type = "split", dir = dir, ratio = ratio, a = a, b = b }
end

function M.tbl(columns: { string }?, empty: string?, show_tags: boolean?): any
    return { type = "table", columns = columns, empty = empty, show_tags = show_tags }
end

function M.list(items: { any }, cursor: number?): any
    return { type = "list", items = items, cursor = cursor }
end

function M.hints(): any
    return { type = "hints" }
end

function M.md(text: string): any
    return { type = "markdown", text = text }
end

function M.nothing(text: string): any
    return { type = "empty", text = text }
end

function M.fill(n: number?): any
    return { fill = n or 1 }
end

function M.len(n: number): any
    return { len = n }
end

-- A form field.
function M.field(key: string, label: string, kind: string?, opts: any?): any
    local f = { key = key, label = label, kind = kind or "text" }
    for k, v in opts or {} do
        f[k] = v
    end
    return f
end

function M.form(id: string, fields: { any }, label: string, action: string, args: any?): any
    return {
        type = "form",
        id = id,
        fields = fields,
        submit = { label = label, action = action, args = args },
    }
end

-- The tab's title line: `Title (shown/total)` plus the query, if any.
function M.title(model: any, extra: string?): string
    local t = string.format("%s (%d)", model.title, model.shown or 0)
    if (model.total or 0) ~= (model.shown or 0) then
        t = string.format("%s (%d of %d)", model.title, model.shown or 0, model.total or 0)
    end
    if extra and extra ~= "" then
        t = t .. " · " .. extra
    end
    return t
end

-- Rule counts as spans: `Urgent 2 · Blocked 1`, in the order of `rules` (`{ name, label, tone }`).
function M.counts(model: any, rules: { any }): any
    local spans = {}
    for _, r in rules do
        local n = (model.rule_counts or {})[r[1]] or 0
        if n > 0 then
            if #spans > 0 then
                table.insert(spans, { text = "  ", dim = true })
            end
            table.insert(spans, { text = string.format("%s %d", r[2], n), tone = r[3], bold = true })
        end
    end
    if #spans == 0 then
        table.insert(spans, { text = "nothing needs attention", dim = true })
    end
    return M.spans(spans)
end

-- The standard tab layout: an optional header line, the main pane (with an optional detail
-- pane beside it, ratio `ratio`), an optional wizard pane below, and the key hints.
function M.page(opts: any): any
    local children, sizes = {}, {}
    if opts.header then
        table.insert(children, opts.header)
        table.insert(sizes, M.len(1))
    end
    local main = opts.main
    if opts.detail then
        main = M.split(opts.dir or "h", opts.ratio or 0.6, main, opts.detail)
    end
    table.insert(children, main)
    table.insert(sizes, M.fill(1))
    if opts.wizard then
        table.insert(children, opts.wizard)
        table.insert(sizes, M.len(opts.wizard_height or 12))
    end
    if opts.hints ~= false then
        table.insert(children, M.hints())
        table.insert(sizes, M.len(1))
    end
    return M.col(children, sizes)
end

-- ---------------------------------------------------------------- keys

-- The focused row, or nil.
function M.focused(model: any): any
    return model.focused
end

-- The selected rows' ids, else the focused row's.
function M.rows(model: any): { string }
    if model.selected and #model.selected > 0 then
        return model.selected
    end
    if model.focused then
        return { model.focused.id }
    end
    return {}
end

-- Returns `f(model, state, row)` for the focused row, or a notice when there is none.
function M.on_row(what: string, f: (any, any, any) -> any): (any, any) -> any
    return function(model, state)
        local r = model.focused
        if r == nil then
            return { notify = "no " .. what .. " selected" }
        end
        return f(model, state, r)
    end
end

-- A key that runs model action `action` on the action rows.
function M.action_key(help: string, action: string, args: any?): any
    return {
        help = help,
        run = function(model, _state)
            if model.focused == nil and #(model.selected or {}) == 0 then
                return { notify = "nothing selected" }
            end
            return { action = action, args = args }
        end,
    }
end

-- `esc`: closes a wizard or the detail pane.
function M.esc_key(): any
    return {
        help = "close the form / detail",
        run = function(_model, state)
            return M.close(state)
        end,
    }
end

-- Splits text on commas or whitespace into a list of words.
function M.words(s: string?): { string }
    local out = {}
    for w in string.gmatch(s or "", "[^,%s]+") do
        table.insert(out, w)
    end
    return out
end

-- A `+a -b` label edit as `{ add, remove }`.
function M.label_edit(s: string?): (any, any)
    local add, remove = {}, {}
    for _, w in M.words(s) do
        if string.sub(w, 1, 1) == "-" then
            table.insert(remove, string.sub(w, 2))
        elseif string.sub(w, 1, 1) == "+" then
            table.insert(add, string.sub(w, 2))
        else
            table.insert(add, w)
        end
    end
    return add, remove
end

return M
