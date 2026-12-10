# Strands Shell counts apparent sizes, so compare with GNU du --apparent-size.
# Only files are measured: GNU also counts a directory's own host size.
head -c 3000 /dev/zero > a
head -c 1 /dev/zero > b
head -c 2000000 /dev/zero > big
: > empty
du --apparent-size a b big empty
du --apparent-size -b a b
du --apparent-size -h a big empty
du --apparent-size -k big
du --apparent-size -c a b
du --apparent-size -sb big
du --apparent-size missing a
echo "status $?"
