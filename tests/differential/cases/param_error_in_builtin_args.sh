# compare: stdout, status-class, stderr-presence
( eval "${missing:?is required}"; echo not reached ) || echo "eval failed"
( . "${missing:?is required}"; echo not reached ) || echo "source failed"
( exec echo "${missing:?is required}" ) || echo "exec failed"
( command echo "${missing:?is required}"; echo not reached ) || echo "command failed"
for i in 1; do ( break "${missing:?is required}"; echo not reached ) || echo "break failed"; done
echo done
