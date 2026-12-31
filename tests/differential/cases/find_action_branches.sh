mkdir -p w/sub
touch w/keep.txt w/old.tmp w/sub/deep.txt
echo "-- the other branch"
find w -name '*.tmp' -exec echo tmp {} \; -o -name '*.txt' -print | sort
find w -name '*.txt' -exec true \; -o -name '*.tmp' -print
find w -name '*.tmp' -print0 -o -name '*.txt' -exec true \; | xargs -0 echo
echo "-- exec plus"
find w -name '*.tmp' -exec echo tmp {} + -o -name keep.txt -exec echo txt {} +
echo "-- stops at the first false or true item"
find w -type f \( -type d -print -o -name '*.txt' -exec true \; \)
find w -name '*.tmp' -print -name nomatch
find w -type f -print -o -print | sort
echo "-- not"
find w ! \( -name '*.tmp' -print \) -type f -exec echo other {} \; | sort
echo "-- no action"
find w -name '*.tmp' -o -name '*.txt' | sort
echo "-- rm"
find w -name '*.tmp' -exec rm {} \; -o -name '*.txt' -print | sort
find w | sort
