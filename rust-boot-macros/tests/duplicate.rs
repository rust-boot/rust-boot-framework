//! Under Option 3 (TypeId-only DI), two components with the same struct name
//! in different modules do NOT collide by default.

use rust_boot_core::AppContext;

mod a {
    use rust_boot_macros::component;

    pub struct Dup;

    #[component]
    impl Dup {
        pub fn new() -> Self {
            Dup
        }
    }
}

mod b {
    use rust_boot_macros::component;

    pub struct Dup;

    #[component]
    impl Dup {
        pub fn new() -> Self {
            Dup
        }
    }
}

#[test]
fn same_name_in_different_modules_coexist() {
    let ctx = AppContext::build().expect("components in different modules should not collide");
    assert!(ctx.get::<a::Dup>().is_some());
    assert!(ctx.get::<b::Dup>().is_some());
}
