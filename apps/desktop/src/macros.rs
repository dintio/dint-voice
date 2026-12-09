//! `module_commands!` declares the Tauri commands a module owns.
//!
//! It generates `pub fn handler(Invoke) -> bool` (via
//! `tauri::generate_handler!`) and `pub const COMMANDS` with the command
//! names, which `main.rs` uses to route each call to its module.

macro_rules! module_commands {
    () => {
        pub fn handler(_invoke: tauri::ipc::Invoke) -> bool {
            false
        }
        pub const COMMANDS: fn() -> &'static [&'static str] = || &[];
    };
    ($($cmd:ident),+ $(,)?) => {
        pub fn handler(invoke: tauri::ipc::Invoke) -> bool {
            let handle: &dyn Fn(tauri::ipc::Invoke) -> bool = &tauri::generate_handler![$($cmd),+];
            handle(invoke)
        }
        pub const COMMANDS: fn() -> &'static [&'static str] = || &[$(stringify!($cmd)),+];
    };
}
