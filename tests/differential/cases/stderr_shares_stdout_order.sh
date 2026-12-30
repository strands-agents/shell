# With `2>&1`, a stream a boundary buffers keeps the order its writes were made in.
{ echo o1; echo e1 >&2; echo o2; } 2>&1
{ echo o1; echo e1 >&2; echo o2; } 2>&1 | cat
f() { echo o1; echo e1 >&2; echo o2; }
f > out 2>&1
cat out
x=$(f 2>&1)
echo "$x"
( echo o1; echo e1 >&2; echo o2 ) 2>&1 | cat
for i in 1 2; do echo o$i; echo e$i >&2; done 2>&1 | cat
sh -c 'echo o1; echo e1 >&2; echo o2' 2>&1 | cat
{ echo o1; echo e1 >&2; echo o2; } > out 2>&1
cat out
{ echo o1; echo e1 >&2; echo o2; } 2>&1 > out
cat out
