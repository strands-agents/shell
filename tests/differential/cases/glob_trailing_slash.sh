mkdir -p d e a/x a/y
touch f a/z
ln -s d ld
ln -s f lf
ln -s missing dangling
echo */
echo d*/
echo a/*/
echo f*/
for d in */; do echo "dir: $d"; done
