--!strict
-- The Cargo manifests (`Cargo.toml`) of every registered project. Frontends narrow the rows
-- to the focused projects through the `project` field.

local common = require("./common")
local ui = require("@ui")
local gui = require("./gui")

local function source(_ctx)
    local found = vett.fs.glob({ pattern = "**/Cargo.toml" })
    local rows = {}
    for _, m in found.matches do
        local dir = string.match(m.relative, "^(.*)/Cargo.toml$") or "."
        table.insert(rows, {
            path = m.path,
            project = m.project,
            relative = m.relative,
            dir = dir,
            workspace_root = dir == ".",
        })
    end
    return rows
end

return vett.package({
    name = "cargo",
    version = "1.0.0",
    description = "Cargo manifests across registered projects",
    caps = { "fs_read" },
    tabs = {
        cargo = {
            title = "Cargo manifests",
            icon = "package",
            position = 90,
            key = "path",
            fields = {
                { key = "project", kind = "text", text = true },
                { key = "relative", kind = "text", text = true },
                { key = "dir", kind = "text", text = true },
                { key = "path", kind = "text", sortable = false },
                { key = "workspace_root", kind = "bool" },
            },
            columns = {
                { key = "project", title = "Project", width = 24 },
                { key = "relative", title = "Manifest" },
            },
            rules = {
                { name = "root", label = "root", tone = "info", when = "is:workspace_root" },
            },
            source = source,
            refresh_on = { "project.*" },
            refresh_every = "5m",
        },
    },
    views = ui.views({
        tab = "cargo",
        render = common.render,
        keys = common.keys,
        toolbar = gui.toolbar,
        tui = { detail = false },
        gui = { detail = true },
    }),
})
