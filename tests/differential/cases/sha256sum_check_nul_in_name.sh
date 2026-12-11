printf 'hello\n' > a
printf '5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03  a\0junk\n' > sums
sha256sum -c sums
echo "status=$?"
printf '\\5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03  a\0junk\n' > escaped
sha256sum -c escaped 2>/dev/null
echo "status=$?"
