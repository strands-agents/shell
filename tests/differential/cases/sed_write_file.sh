echo a > f; echo b > g
sed -n -e 'w out' -e '/z/w none' f g
cat out none
