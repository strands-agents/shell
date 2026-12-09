# A builtin's `RANDOM=` prefix lasts for that command only, so it doesn't reseed the shell.
RANDOM=42
echo $RANDOM
RANDOM=7 true
after=$RANDOM
RANDOM=7
seeded=$RANDOM
[ "$after" != "$seeded" ] && echo not reseeded
