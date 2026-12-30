# Nested arithmetic, [[ ]], test and find expressions within the limit.
echo $((((((((((((7))))))))))))
echo $((- - - - - - - - - - 7))
echo $((! ! ! ! ! ! ! ! ! ! 7))
echo $((~~~~~~~~~~7))
echo $((1**1**1**1**1**1**1**1**1**1**7))
echo $((a=a=a=a=a=a=a=a=a=a=7))
echo $((1?1?1?1?1?1?1?1?1?1?7:0:0:0:0:0:0:0:0:0:0))
echo $(($(($(($(($(($(($(($(($(($(($((7))))))))))))))))))))))
v=abcdef
echo ${v:((((((((((2))))))))))}
[[ 1 -eq "((((((((((1))))))))))" ]]; echo $?
[[ ( ( ( ( ( ( ( ( ( ( a == a ) ) ) ) ) ) ) ) ) ) ]]; echo $?
[[ a == a || ( ( ( ( ( ( ( ( ( ( a == b ) ) ) ) ) ) ) ) ) ) ]]; echo $?
[[ ! ! ! ! ! ! ! ! ! ! a == a ]]; echo $?
[ \( \( \( \( \( \( \( \( \( \( a = a \) \) \) \) \) \) \) \) \) \) ]; echo $?
test \( \( \( \( \( \( \( \( \( \( a = b \) \) \) \) \) \) \) \) \) \); echo $?
touch hit miss
find . \( \( \( \( \( \( \( \( \( \( -name hit \) \) \) \) \) \) \) \) \) \)
find . ! ! ! ! ! ! ! ! ! ! -name hit
# Long flat lists.
i=0
while [ $i -lt 100 ]; do
  names="$names -name x$i -o"
  groups="$groups ( a = b ) -o"
  conds="$conds ( a == b ) ||"
  i=$((i + 1))
done
find . $names -name hit
test $groups a = a; echo $?
eval "[[ $conds a == a ]]"; echo $?
