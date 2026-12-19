--!strict
-- The cargo views' shared logic: the manifests, a detail pane, and keys to open them.

local ui = require("./ui")

local M = {}

-- The manifest's directory (absolute).
function M.dir(r): string
    local path = ui.s(r.path)
    return string.match(path, "^(.*)/Cargo.toml$") or path
end

function M.detail(r): any
    if r == nil then
        return ui.block("Manifest", ui.nothing("no manifest selected"))
    end
    return ui.block(
        ui.s(r.relative),
        ui.kv({
            { "project", ui.s(r.project) },
            { "manifest", ui.s(r.relative) },
            { "directory", ui.s(r.dir) },
            { "path", ui.s(r.path) },
            { "workspace root", if ui.v(r.workspace_root) then "yes" else "no", if ui.v(r.workspace_root) then "info" else nil },
        })
    )
end

function M.render(model, state, _surface: string): any
    return ui.page({
        header = ui.counts(model, { { "root", "Workspace roots", "info" } }),
        main = ui.block(ui.title(model, if model.query ~= "" then model.query else nil), ui.tbl(nil, "no Cargo manifests")),
        detail = if state.detail then M.detail(model.focused) else nil,
    })
end

function M.keys(_surface: string): any
    return {
        enter = {
            short = "inspect",
            help = "show or hide the manifest's details",
            run = function(_model, state)
                return { state = ui.set(state, { detail = not state.detail }) }
            end,
        },
        e = {
            short = "edit",
            help = "open the manifest in the editor",
            run = ui.on_row("manifest", function(_m, _s, r)
                return { launch = { kind = "editor", path = ui.s(r.path) } }
            end),
        },
        t = {
            short = "terminal",
            help = "open a terminal in the manifest's directory",
            run = ui.on_row("manifest", function(_m, _s, r)
                return { launch = { kind = "terminal", path = M.dir(r) } }
            end),
        },
        y = {
            short = "copy path",
            help = "copy the manifest's path",
            run = ui.on_row("manifest", function(_m, _s, r)
                return { copy = ui.s(r.path) }
            end),
        },
    }
end

return M
