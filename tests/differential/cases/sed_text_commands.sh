printf 'a\n' | sed -e '1i foo' -e 's/a/b/'
printf 'a\n' | sed '1a foo\tbar'
printf 'a\n' | sed '1a\  foo'
printf 'a\nb\n' | sed '1a\
one\
two
s/b/c/'
