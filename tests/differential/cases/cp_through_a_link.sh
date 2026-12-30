# compare: stdout, status
try() { "$@" 2>/dev/null; echo "$* -> $?"; }
mkdir from to; echo keep > from/f; ln -s ../from/f to/f
try cp -r from/. to
cat from/f
