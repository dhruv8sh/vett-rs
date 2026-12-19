//! Rebuilds when any embedded Luau file changes (`include_dir!` alone does not tell every
//! build cache).
fn main() {
    println!("cargo:rerun-if-changed=lua");
}
