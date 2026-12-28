# Shell syntax and argument expansion

Apply this guide when a change affects how Shell parses a script or passes expanded arguments to a command. Start with `src/parser.rs` and `src/exec.rs`.

Trace one changed expression from the script to the arguments the command receives. For a quoting change, compare `"$@"` and `"$*"` with arguments such as `'x y'` and `z`. The first preserves two arguments. The second joins them into one with the default field separator.

Look for a regression case in `tests/differential/cases/` that distinguishes the old and intended behavior. `cargo test --locked --test differential` compares Shell's results with the recorded Bash results. Check that the relevant case actually ran and that its expected output agrees with the intended behavior.
