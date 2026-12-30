# compare: stdout, status
printf 'a\n' | sed 's/$/\r/' | tr '\r' R
printf 'a.b\n' | sed 's/\./\t/;s/b/[\0\&\\]/'
echo 'a|b' | sed 's|a\|b|X|'
echo 'a[b' | sed 's[a[b['
echo 'a/b' | sed 'y/a\/b/x\ny/'
printf 'a\\b\n' | sed 'y/\\/-/'
echo one | sed '/one/a three\nfour'
echo one | sed '/one/a back\\slash'
echo one | sed 'a\'
printf one | sed '$a\'
echo one | sed '1i\'
