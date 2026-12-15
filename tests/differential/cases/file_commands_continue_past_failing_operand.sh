# tee, chmod, cp, sed, wc, touch and ls report each failing operand and still handle the rest (#335).
echo y | tee nodir/a nodir/b out
echo "rc=$?"
cat out
echo x | tee '' | cat
echo "rc=$?"
echo hi > f
chmod 600 missing1 missing2 f
echo "rc=$?"
ls -l f | cut -c1-10
mkdir d
cp missing f d
echo "rc=$?"
ls d
sed s/h/H/ missing f
echo "rc=$?"
sed -i s/h/H/ missing f
echo "rc=$?"
cat f
wc -l missing f | while read -r n name; do echo "$n $name"; done
wc missing f > /dev/null
echo "rc=$?"
touch nodir/a nodir/b c
echo "rc=$?"
ls nope1 nope2 f c
echo "rc=$?"
