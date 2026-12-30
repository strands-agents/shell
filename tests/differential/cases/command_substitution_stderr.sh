x=$(ls missing-file)
echo "rc=$? x=[$x]"
f() { echo err >&2; echo out; }
y=$(f)
echo "y=$y"
z=$(ls missing-file 2>&1)
echo "z=${z:+set}"
