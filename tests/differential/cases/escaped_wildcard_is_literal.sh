# A backslash before a wildcard keeps it literal, with and without matching files.
echo \* \*.txt a\?b \[ab\]
touch one.txt two.txt axb a
echo \* \*.txt a\?b \[ab\]
for f in \*.txt; do echo "$f"; done
# Next to an unquoted expansion, and inside a default word.
x=o; echo $x\* $x\?e.txt
echo ${unset:-\*} ${unset:-o\*} ${unset:-one.txt a\*}
v=\*.txt; echo "$v"
# Quoted next to an unquoted expansion, and in a here-document delimiter.
echo $x"*" $x'?e.txt'
cat <<E\*F
$x
E*F
