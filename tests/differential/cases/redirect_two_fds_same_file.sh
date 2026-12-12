# Before the #373 fix every line here lost stdout, except "write both, two
# writes", which already printed e. Write order: redirect_two_fds_interleaved.
f() { echo o; echo e >&2; }
echo o >> a 2>> a
echo "append both: $(cat a)"
f >> b 2>> b
echo "append both, two writes:" $(cat b)
f > c 2>> c
echo "write and append:" $(cat c)
echo o > d 2> d
echo "write both: $(cat d)"
# Matches bash only because stdout's drain runs before stderr's.
f > g 2> g
echo "write both, two writes:" $(cat g)
echo keep > h
f >> h 2>> h
echo "append to existing:" $(cat h)
