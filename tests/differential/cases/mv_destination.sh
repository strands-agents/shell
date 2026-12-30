# compare: stdout, status
try() { "$@" 2>/dev/null; echo "$* -> $?"; }
echo a > a; echo b > b
try mv a missing/
try mv b missing/
try mv a b/
try mv a a
cat a b
mkdir dir full empty; echo f > dir/f; echo g > full/g
try mv dir dir/sub
try mv dir a
try mv dir/ empty/
ls empty empty/dir
try mv empty/dir new/
ls new
mkdir full/a
try mv a full
try mv b new
ls new
mkdir one two both; echo 1 > one/f; echo 2 > two/f; echo 3 > g
try mv one/f two/f g both
cat both/f both/g two/f
try mv nope new/
echo r > readme
try mv readme README
ls | grep -i readme
