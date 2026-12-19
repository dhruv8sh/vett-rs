//! Every misuse of `#[primitive]` and `#[derive(LuauType)]` is a compile error with a clear
//! message. The expected messages live next to each case in `tests/ui/*.stderr`.

#[test]
fn compile_fail() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/ui/*.rs");
}
