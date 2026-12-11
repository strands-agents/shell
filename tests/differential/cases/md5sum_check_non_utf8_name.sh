# The name byte \377 isn't UTF-8; it must not match a file named a<U+FFFD>.
printf 'hello\n' > "a$(printf '\357\277\275')"
printf 'b1946ac92492d2347c6235b4d2611184  a\377\n' > sums
md5sum -c sums 2>/dev/null > out
echo "status=$?"
grep -o -e 'FAILED.*' -e 'OK' out
md5sum -c --status sums
echo "status=$?"
