//! The first-party worktrees package, shipped beside `vett`.

fn main() -> std::io::Result<()> {
    vett_sdk::run(vett_pkg_worktrees::Worktrees)
}
