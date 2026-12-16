f() { echo out; echo err >&2; }
ls /nonexistent-dir &>/dev/null
echo "amp rc=$?"
f &>both
echo "amp: $(cat both)"
f &>>both
echo "amp append: $(cat both)"
ls /nonexistent-dir >&/dev/null
echo "dup rc=$?"
f >&dup
echo "dup: $(cat dup)"
target=var
f >&$target
echo "dup var: $(cat var)"
{ echo group; echo group-err >&2; } &>group
echo "group: $(cat group)"
if command -v cd >&/dev/null; then echo "command -v found cd"; fi
echo background & wait
echo to-stderr 2>/dev/null >&2
[ -e 2 ] || echo "no file named 2"
echo closed >&- 2>/dev/null
[ -e - ] || echo "no file named -"
echo end
