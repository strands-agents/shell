echo 'x^2' | sed 's/x^2/y/'
echo 'a^b' | sed 's/\(a^\)b/X/'
echo 'a$b' | sed 's/a$b/X/'
echo 'a&b' | sed 's/[&&]/X/'
echo '[[foo]]' | sed 's/[[]foo]]/X/'
echo 'a-b~c' | sed 's/[~-]/X/g'
echo 'xaab' | sed 's/[^x]/-/g'
printf 'a\nb\nc\nd\n' | sed '1 , 2 d # the first two'
printf 'a\nb\n' | sed '#n
p'
printf 'a\nb\nc\nd\ne\n' | sed '3,${1,2d}'
printf '%s\n' +added -removed ' context' '++x' '?' > diff
sed '/^\+/d' diff
sed 's/\(\+x\)/<\1>/;s/zz\|\?/Q/' diff
