printf 'a' | { read x; echo "rc=$? [$x]"; }
x=old; read x < /dev/null; echo "rc=$? [$x]"
x=old y=old; read x y < /dev/null; echo "rc=$? [$x] [$y]"
printf 'a b' | { read x y; echo "rc=$? [$x] [$y]"; }
printf 'a\nb' > f
while read -r x || [ -n "$x" ]; do echo "[$x]"; done < f
printf 'a\nb\n' > g
while read -r x || [ -n "$x" ]; do echo "[$x]"; done < g
REPLY=old; read < /dev/null; echo "rc=$? [$REPLY]"
