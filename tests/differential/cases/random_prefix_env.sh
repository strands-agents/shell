# A builtin's `RANDOM=` prefix reaches the program as a plain `RANDOM=7`, and only for that command.
RANDOM=7 env | grep '^RANDOM='
env | grep -c '^RANDOM='
echo done
