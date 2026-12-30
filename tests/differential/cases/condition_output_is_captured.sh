printf 'one\ntwo\n' > f
echo "if: [$(if grep one f; then echo found; fi)]"
echo "elif: [$(if grep three f || echo no; false; then :; elif grep two f; then echo found; else echo never; fi)]"
echo "else: [$(if cat f; false; then :; else echo else; fi)]"
if grep one f; then echo found; fi > g
echo "file:" $(cat g)
if grep one f; then echo found; fi | sed 's/^/pipe: /'
echo "while: [$(n=0; while echo "n=$n"; [ $n -lt 2 ]; do n=$((n + 1)); echo body; done; echo "last $n")]"
echo "until: [$(until echo tested; do :; done)]"
echo "read: [$(while read -r x; do echo "<$x>"; done < f)]"
until echo once; do :; done > g
echo "until file:" $(cat g)
echo "break: [$(while echo a; do break; done)]"
f() { if echo cond; then return 3; fi; }
echo "return: [$(f; echo $?)]"
set -e
echo "errexit: [$(if false; then :; else echo ok; fi)]"
