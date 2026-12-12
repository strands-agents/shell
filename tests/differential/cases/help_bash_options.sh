# known-difference: help has no -d or -m, treats NAMEs as literal names instead of patterns, and fails when any NAME has no topic
# compare: stdout, status
help -d cd >/dev/null 2>&1; echo "-d: $?"
help -m cd >/dev/null 2>&1; echo "-m: $?"
help 'c?' >/dev/null 2>&1; echo "pattern: $?"
help -s cd nosuch_xyz >/dev/null 2>&1; echo "some unknown: $?"
