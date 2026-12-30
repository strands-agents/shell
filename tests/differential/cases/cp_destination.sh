# compare: stdout, status
try() { "$@" 2>/dev/null; echo "$* -> $?"; }
echo a > a; echo b > b
try cp a missing/
try cp b missing/
try cp a a
ls
mkdir -p dir/in full/dir empty; echo f > dir/f; echo g > full/dir/g
try cp -r dir/ empty/
ls empty empty/dir
try cp -r dir full
ls full/dir
try cp -r dir/. empty
ls empty
try cp -r dir new/
ls new
try cp -r dir a
cat a
try cp -r dir dir/in/sub
test -e dir/in/sub/in/sub && echo 'copied into itself'
try cp a new/
ls new
mkdir -p one two both; echo 1 > one/f; echo 2 > two/f
try cp one/f two/f both
try cp a a both/
cat both/a both/f
mkdir -p up/down out/in; echo new > up/R; echo old > out/R
try cp -r up/down/.. out/in
cat out/R; ls out/in
mkdir -p self/m; echo 1 > self/a; echo 2 > self/z
(cd self && try cp -r . m); test -e self/m/m/m && echo "copied into itself"
try cp -r self/a missing
try cp nope new/
