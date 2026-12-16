( eval "${missing:?is required}"; echo not reached ) || echo "eval failed"
( . "${missing:?is required}"; echo not reached ) || echo "source failed"
( exec echo "${missing:?is required}" ) || echo "exec failed"
( command echo "${missing:?is required}"; echo not reached ) || echo "command failed"
( exit "${missing:?is required}"; echo not reached ) || echo "exit failed"
( f() { return "${missing:?is required}"; }; f; echo not reached ) || echo "return failed"
for i in 1; do ( break "${missing:?is required}"; echo not reached ) || echo "break failed"; done
for i in 1; do ( continue "${missing:?is required}"; echo not reached ) || echo "continue failed"; done
echo done
