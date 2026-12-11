# touch sets the access and modification times apart; stat reports each.
: > f
touch -m -d 2020-01-01T00:00:00.5Z f
touch -a -d 2000-01-01T00:00:00.25Z f
stat -c '%X|%.3X|%-16.2X|%x' f
stat -c '%Y|%.3Y|%y' f
stat f | grep -E '^(Access|Modify): [0-9]'
