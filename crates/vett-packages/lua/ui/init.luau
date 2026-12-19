--!strict
-- Shared widgets and views for vett's packages. Other packages use it with
-- `require("@ui")` (this package's `lib.luau`); it exports nothing itself.

return vett.package({
    name = "ui",
    version = "1.0.0",
    description = "Widgets and view constructors shared by vett's packages (require(\"@ui\"))",
})
