# known-difference: an array assignment with an escaped wildcard as its key, like m[\*]=(1), doesn't parse, so nothing in the script runs
f() { m[\*]=(1); }
echo reached
