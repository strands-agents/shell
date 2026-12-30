# Nested groups, and a word with 8 nested expansions.
( { echo group; } )
echo "${unset:-${unset:-${unset:-${unset:-${unset:-${unset:-${unset:-${unset:-word}}}}}}}}"
echo "status $?"
