# A `RANDOM=` prefix on a builtin still reports that RANDOM is readonly.
readonly RANDOM
RANDOM=7 true
echo "status $?"
