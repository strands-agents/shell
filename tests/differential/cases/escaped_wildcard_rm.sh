# `rm -f \*` removes only a file named `*`.
touch '*' keep1 keep2
rm -f \*
echo "status $?"
ls
rm -f \*
ls
d=.; rm -f $d/\*
ls
