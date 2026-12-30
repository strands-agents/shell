# A script sed can't follow changes nothing and says so.
printf 'a\n' > f
for script in 's/a/X/k' 's/a/X/0' 's/a/X' 's/[/X/' 's//X/' '2' '0p' '1,d' '1,2q' '}' '{p' \
  'y/a/b/g' '/a/dg' '{p}d' 's/(a)/\1/' 'w' '$a' 's/a/b
/'; do
  sed -i "$script" f 2>/dev/null
  test "$?" -ne 0 && echo "refused: $script"
done
sed --nope p f 2>/dev/null
test "$?" -ne 0 && echo 'refused: --nope'
cat f
