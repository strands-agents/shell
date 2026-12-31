# A writer whose reader exits early stops without an error, as SIGPIPE does (#376).
seq 100000 > big
mkdir d
for i in $(seq 3000); do : > d/f$i; done
cat big | head -1
cat -n big | head -1
cat big big big big | head -1
cat big nonexistent | head -1
cat < big | head -1
cat /dev/zero | head -c 3 > zeros
sed s/1/x/ big | head -1
sort -r big | head -1
head -50000 big | head -1
tail -50000 big | head -1
cut -c1-2 big | head -1
tr 1 x < big | head -1
nl big | head -1
rev big | head -1
paste big big | head -1
uniq big | head -1
ls d | head -1
base64 big | head -1
{ cat big; echo after; } | head -1
f() { sed s/1/y/ big; }
f | head -1
