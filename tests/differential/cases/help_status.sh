# compare: stdout, status
help -s cd >/dev/null; echo "known: $?"
help -s -- cd >/dev/null; echo "after --: $?"
help -s test | cut -d: -f1
help -s [ | cut -d: -f1
help -s read | cut -d: -f1
help nosuch_xyz 2>/dev/null; echo "unknown: $?"
help -x cd >/dev/null 2>&1; echo "bad option: $?"
help -s cd nosuch_xyz 2>/dev/null | cut -d: -f1
