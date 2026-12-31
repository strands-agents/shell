printf '1\n2\n3\n4\n5\n' > in
echo "-- cat reads the rest"
{ head -n 1; cat; } < in
echo "-- read loop"
{ head -n 1; while read -r l; do echo "got $l"; done; } < in
echo "-- head twice"
{ head -n 2; head -n 1; cat; } < in
echo "-- no lines"
{ head -n 0; cat; } < in
echo "-- more lines than the file has"
{ head -n 9; cat; } < in
echo "-- last line without a newline"
printf 'a\nb' > short
{ head -n 1; cat; } < short
echo
echo "-- longer than one buffer"
i=0
while [ "$i" -lt 3000 ]; do echo "line $i"; i=$((i + 1)); done > long
{ head -n 1500 > /dev/null; head -n 1; } < long
