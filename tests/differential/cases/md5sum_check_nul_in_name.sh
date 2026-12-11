printf 'hello\n' > a
printf 'b1946ac92492d2347c6235b4d2611184  a\0junk\n' > sums
md5sum -c sums
echo "status=$?"
printf '\\b1946ac92492d2347c6235b4d2611184  a\0junk\n' > escaped
md5sum -c escaped 2>/dev/null
echo "status=$?"
