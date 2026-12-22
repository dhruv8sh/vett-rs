--!strict
-- Widgets, cells, view-state helpers and view constructors shared by vett's packages:
-- `local ui = require("@ui")`. Edit it here (`<config>/lua/ui/lib.luau`) to change every
-- package that uses it.
--
-- Conventions (all first-party views):
-- - A wizard is a view state: `state.mode = "<form id>"` while its form shows; the open key
--   returns `M.open(state, id, prefill)`, `esc` returns `M.close(state)`.
-- - A detail pane is `state.detail = true`, toggled by `enter`.
-- - Every key has a `short` name (one or two words, for the hint bar) and a full `help`.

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

-- `opts`: `tint = false` stops colouring rows by their rule tag's tone (on by default);
-- `align` sets cell alignment.
function M.tbl(columns: { string }?, empty: string?, show_tags: boolean?, opts: any?): any
    local o = opts or {}
    return { type = "table", columns = columns, empty = empty, show_tags = show_tags, tint = o.tint, align = o.align }
end

function M.list(items: { any }, cursor: number?): any
    return { type = "list", items = items, cursor = cursor }
end

-- The key hints: of one `scope` ("package" or "item"), or of both.
function M.hints(scope: string?): any
    return { type = "hints", scope = scope }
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
        table.insert(spans, { text = if model.loading then "loading…" else "nothing needs attention", dim = true })
    end
    return M.spans(spans)
end

-- ---------------------------------------------------------------- layouts

-- `children` left to right, top to bottom, in `columns` equal cells.
function M.grid(children: { any }, columns: number, opts: any?): any
    local o = opts or {}
    return { type = "grid", children = children, columns = columns, gap = o.gap, row_height = o.row_height }
end

-- Sub-pages: `pages` is a list of `{ title, child, badge?, tone? }`, `selected` 1-based.
-- With `state_key`, the GUI's titles set `state[state_key]` when clicked; the TUI switches
-- pages through keys the view binds (see `M.page_keys`).
function M.tabs(pages: { any }, selected: number, state_key: string?): any
    return {
        type = "tabs",
        pages = pages,
        selected = selected,
        select = if state_key then { state_key = state_key } else nil,
    }
end

-- A scrollable region; `offset` is the TUI's first row.
function M.scroll(child: any, offset: number?, max_height: number?): any
    return { type = "scroll", child = child, offset = offset, max_height = max_height }
end

-- A stat tile: `opts` has `value?`, `subtitle?`, `tone?`, `child?`.
function M.card(title: string, opts: any?): any
    local o = opts or {}
    return { type = "card", title = title, value = o.value, subtitle = o.subtitle, tone = o.tone, child = o.child }
end

-- A fixed-width `side` panel beside `main`; `position` is "left" (default) or "right".
function M.sidebar(side: any, main: any, width: number?, position: string?): any
    return { type = "sidebar", side = side, main = main, width = width, position = position }
end

-- `top` in a panel centred over `child`; `width`/`height` are percent.
function M.overlay(child: any, top: any, opts: any?): any
    local o = opts or {}
    return { type = "overlay", child = child, top = top, width = o.width, height = o.height, title = o.title }
end

-- Empty space inside a `col` or `row`.
function M.spacer(size: number?): any
    return { type = "spacer", size = size }
end

-- A row of buttons and links: what does not fit collapses into a "⋯" menu. Nil entries
-- are skipped; nil when nothing is left.
function M.toolbar(buttons: { any }): any?
    local out = {}
    for _, b in buttons do
        if b ~= nil then
            table.insert(out, b)
        end
    end
    if #out == 0 then
        return nil
    end
    return M.row(out)
end

-- A table beside (`opts.dir = "h"`, default) or above (`"v"`) a detail pane; no pane
-- when `detail` is nil. `opts.ratio` is the table's share.
function M.master_detail(main: any, detail: any?, opts: any?): any
    if detail == nil then
        return main
    end
    local o = opts or {}
    return M.split(o.dir or "h", o.ratio or 0.6, main, detail)
end

-- A grid of `cards` (`opts.columns`, default 4; `opts.height`, the grid's length) above
-- `body`.
function M.dashboard(cards: { any }, body: any, opts: any?): any
    local o = opts or {}
    if #cards == 0 then
        return body
    end
    local columns = o.columns or 4
    local rows = math.ceil(#cards / columns)
    return M.col({ M.grid(cards, columns, { gap = o.gap }), body }, { M.len(o.height or rows * 4), M.fill() })
end

-- Sub-pages from builders: `pages` is a list of `{ title, build, badge?, tone? }` where
-- `build()` returns the page's widget; only the selected page is built. The selected
-- page is `state[state_key]` (default 1).
function M.paged(pages: { any }, state_key: string, state: any): any
    local selected = math.clamp((state and state[state_key]) or 1, 1, math.max(#pages, 1))
    local out = {}
    for i, p in pages do
        local child = if i == selected then p.build() else M.nothing("")
        table.insert(out, { title = p.title, child = child, badge = p.badge, tone = p.tone })
    end
    return M.tabs(out, selected, state_key)
end

-- Keys switching `n` pages of `state[state_key]`: `[`/`]` and `1`..`n`, active only while
-- `when(state)` holds (otherwise the key passes on, e.g. to the shell's tab switching).
function M.page_keys(n: number, state_key: string, when: ((any) -> boolean)?): any
    local function go(f: (number) -> number)
        return function(_model, state)
            if when and not when(state) then
                return { pass = true }
            end
            local now = state[state_key] or 1
            return { state = M.set(state, { [state_key] = math.clamp(f(now), 1, n) }) }
        end
    end
    local keys = {
        ["["] = { short = "prev page", help = "show the previous page", run = go(function(i) return if i <= 1 then n else i - 1 end) },
        ["]"] = { short = "next page", help = "show the next page", run = go(function(i) return if i >= n then 1 else i + 1 end) },
    }
    for i = 1, n do
        keys[tostring(i)] = { short = "page " .. i, help = "show page " .. i, run = go(function(_) return i end) }
    end
    return keys
end

-- A side panel and the main area: `opts.width`, `opts.position`.
function M.with_sidebar(side: any, main: any, opts: any?): any
    local o = opts or {}
    return M.sidebar(side, main, o.width, o.position)
end

-- `top` as a modal panel titled `title` over `base`.
function M.modal(base: any, top: any, title: string?): any
    return M.overlay(base, top, { title = title })
end

-- `pane` with the highlighted item's `actions` (a `M.toolbar`, or nil for none) inside it:
-- under its title, or at its foot with `foot`.
function M.with_actions(pane: any, actions: any?, foot: boolean?): any
    if actions == nil then
        return pane
    end
    local boxed = pane.type == "block"
    local inner = if boxed then pane.child else pane
    local col = if foot
        then M.col({ inner, actions }, { M.fill(), M.len(1) })
        else M.col({ actions, inner }, { M.len(1), M.fill() })
    if boxed then
        return M.set(pane, { child = col })
    end
    return col
end

-- The standard tab layout: an optional header line, the main pane (with an optional detail
-- pane beside it, ratio `ratio`) and the key hints; an open wizard is a popup over it all,
-- `wizard_size` percent of each side (default 80).
--
-- Actions belong to one of three levels, each with its own place. Global ones (the shell's)
-- are never in a page. The package's are `toolbar` in `M.views` (GUI) and the last hint
-- line (TUI). The highlighted item's are `actions` (GUI: buttons in the detail pane, or at
-- the foot of the main pane while that is closed) and `item_hints = true` (TUI: their own
-- hint line). A key says which it is with `scope = "item"`; the default is the package.
function M.page(opts: any): any
    local children, sizes = {}, {}
    if opts.header then
        table.insert(children, opts.header)
        table.insert(sizes, M.len(1))
    end
    local main = opts.main
    if opts.detail then
        main = M.split(opts.dir or "h", opts.ratio or 0.6, main, M.with_actions(opts.detail, opts.actions))
    else
        main = M.with_actions(main, opts.actions, true)
    end
    table.insert(children, main)
    table.insert(sizes, M.fill(1))
    if opts.hints ~= false then
        if opts.item_hints then
            table.insert(children, M.hints("item"))
            table.insert(sizes, M.len(1))
        end
        table.insert(children, M.hints(if opts.item_hints ~= nil then "package" else nil))
        table.insert(sizes, M.len(1))
    end
    local page = M.col(children, sizes)
    if opts.wizard then
        local size = opts.wizard_size or 80
        return M.overlay(page, opts.wizard, { width = size, height = size })
    end
    return page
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

-- An item key that runs model action `action` on the action rows; `short` names it in the
-- hint bar.
function M.action_key(help: string, action: string, args: any?, short: string?): any
    return {
        scope = "item",
        help = help,
        short = short,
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
        short = "close",
        help = "close the open form or detail pane",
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

-- ---------------------------------------------------------------- views

-- The terminal and desktop views of tab `o.tab`, for a package's `views`:
--   tab       the tab id; the views are `<tab>.tui` and `<tab>.gui`
--   render    function(model, state, surface, toolbar?) returning the body
--   keys      the keys table, or function(surface) returning it
--   tui, gui  each surface's initial view state
--   toolbar   optional function(model, state) for the package's own actions; it goes above the
--             body unless `toolbar_in_body`, where it is passed to `render` instead
--   on_result optional, as in a view
function M.views(o: any): any
    local out = {}
    for _, surface in { "tui", "gui" } do
        local cfg = o[surface] or {}
        -- Per-surface form: `{ render, keys, toolbar, on_result, state }`; the older form
        -- shares `o.render`/`o.keys` and gives the initial state directly.
        local split = cfg.render ~= nil
        local initial = if split then cfg.state or {} else cfg
        local draw = if split then cfg.render else o.render
        local k = if split then cfg.keys else o.keys
        local keys = if type(k) == "function" then k(surface) else k
        local bar = if surface == "gui" then (if split then cfg.toolbar else o.toolbar) else nil
        out[o.tab .. "." .. surface] = {
            init = function(_tab)
                return M.set(initial)
            end,
            render = function(model, state)
                local top = if bar then bar(model, state) else nil
                if top == nil then
                    return draw(model, state, surface)
                elseif o.toolbar_in_body then
                    return draw(model, state, surface, top)
                end
                return M.col({ top, draw(model, state, surface) }, { M.len(36), M.fill() })
            end,
            keys = keys,
            on_result = if split and cfg.on_result ~= nil then cfg.on_result else o.on_result,
        }
    end
    return out
end

-- Several `M.views` results as one `views` table.
function M.all_views(...: any): any
    local out = {}
    for _, v in { ... } do
        for k, x in v do
            out[k] = x
        end
    end
    return out
end

return M
