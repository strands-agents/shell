# known-difference: two fds on one file land in fd order (stdout, then stderr), not write order (#442)
f() { echo o1; echo e >&2; echo o2; }
f >> a 2>> a
echo "append, stdout around stderr:" $(cat a)
g() { echo e >&2; echo o; }
g >> b 2>> b
echo "append, stderr first:" $(cat b)
g > c 2> c
echo "write, stderr first:" $(cat c)
