if true; then if true; then echo if; fi fi
{ { echo group; } }
for i in 1; do while true; do echo loop; break; done done
case x in x) { echo case; } esac
f() { if true; then echo function; fi }
f
if true; then (echo subshell) fi
echo fi fi
eval '{ (echo group) >out }' 2>/dev/null || echo refused
eval 'if true; then (echo if) >out fi' 2>/dev/null || echo refused
