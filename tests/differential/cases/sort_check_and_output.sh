printf 'b\na\n' > t.txt
sort -c t.txt 2> /dev/null
echo "$?"
sort -C t.txt
echo "$?"
# the output can be the input
sort -o t.txt t.txt
echo "$?"
cat t.txt
sort -c t.txt
echo "$?"
printf 'c\n' | sort -r t.txt -
sort nothere 2> /dev/null
echo "$?"
sort -k 0 t.txt 2> /dev/null
echo "$?"
