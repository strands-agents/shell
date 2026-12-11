# `command NAME ARGS` expands its arguments once, like any other command (#364).
command echo $(echo once >> count; echo x)
cat count
n=0
command echo $((n += 1)) "$n"
builtin command echo $((n += 1)) "$n"
printf 'l1\nl2\n' | { command echo "got: $(cat)"; }
command echo "a  b"
command printf '%s\n' '$HOME' "\$n"
command printf '[%s]\n' '' ""
v='$(echo injected)'
command echo $v
command printf '%s\n' '*'
touch f1
command printf '%s\n' f*
command $(exit 3)
echo "status=$?"
