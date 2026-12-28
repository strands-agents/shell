# Environment and variable scope

Apply this guide when a change affects variable assignment, export, or the environment a child command receives. Start with `src/shell.rs` and `src/exec.rs`.

Follow a variable from the caller into a function or child command, then inspect its value after control returns. For example, a prefix assignment on a function call should reach commands inside that call. After the call, the previous value should be visible again unless the function deliberately changes its scope.

Use `cargo test --locked --test lookup_and_env` to check these boundaries. For a change to temporary assignments, look for assertions about both the value inside the call and the value in the following command.
