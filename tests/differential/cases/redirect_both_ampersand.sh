cat missing-file &> all.txt
echo "status=$?"
[ -s all.txt ] && echo "all has content"
