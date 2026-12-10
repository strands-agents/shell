# The name byte \377 isn't UTF-8; it must not match a file named a<U+FFFD>.
printf 'hello\n' > "a$(printf '\357\277\275')"
printf '5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03  a\377\n' > sums
sha256sum -c sums 2>/dev/null > out
echo "status=$?"
grep -o -e 'FAILED.*' -e 'OK' out
sha256sum -c --status sums
echo "status=$?"
