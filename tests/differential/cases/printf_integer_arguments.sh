printf '%d %d %d %d %d\n' "'A" '"B' 0x10 0X1f 010
printf '%d %d %d %d\n' ' 42' -0x10 -010 +5
printf '%x %X %o %u\n' 0xff "'a" 010 -1
printf '%5d|%-5x|%05o\n' 0x10 "'A" 010
printf '%d %d\n' 9223372036854775807 -9223372036854775808
printf '%d|%d\n' '' "'"
echo "valid: $?"
printf '%d|' abc 3abc 3.5 '42 ' 08 0x
echo " invalid: $?"
printf '%d%b' x '\c'
echo " after %b stop: $?"
