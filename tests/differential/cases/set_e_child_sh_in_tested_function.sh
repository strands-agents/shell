set -e
f() { sh -c 'set -e; false; echo child-continued'; echo "f-after $?"; false; echo f-end; }
f || echo f-failed
{ sh -c 'false; echo child-no-errexit'; false; echo group-end; } || echo group-failed
(sh -c 'set -e; false; echo subshell-child'; false; echo subshell-end) && echo subshell-ok
eval 'sh -c "set -e; false; echo eval-child"; echo "eval-after $?"' || echo eval-failed
echo after
