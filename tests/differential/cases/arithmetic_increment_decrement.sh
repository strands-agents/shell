i=5
echo "$((++i))"
echo "$((--i + 2))"
echo "$i"
echo "$((i++*2))"
echo "$i"
echo "$((i---2))"
echo "$i"
echo "$((- -i))"
echo "$((--2))"
echo "$((++(2)))"

i=9223372036854775807
echo "$((i++))"
echo "$i"
echo "$((--i))"
