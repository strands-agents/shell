# A later stage writes 65 stderr lines while the earlier stage's output goes unread (#366).
a=""; i=1; while [ $i -le 65 ]; do a="$a nodir/$i"; i=$((i+1)); done
i=1; while [ $i -le 65 ]; do echo "line $i"; i=$((i+1)); done > lines
grep line lines | rm $a
echo "rc=$?"
grep line lines | cat $a
echo "rc=$?"
