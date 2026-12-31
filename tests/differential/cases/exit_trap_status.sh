sh -c 'trap "echo removed" exit; trap - exit; echo kept'
sh -c 'trap "echo bye \$?; exit" EXIT; exit 3'; echo "child $?"
trap 'echo top; exit 7' 0
true
