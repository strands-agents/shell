printf 'a\r\nb\r\n' > crlf
sed -i 's/a/X/' crlf
wc -c < crlf | tr -d ' '
printf 'a\nb' > short
sed -i 's/b/X/' short
wc -c < short | tr -d ' '
printf 'one' > first
printf 'two\n' > second
sed 's/x/y/' first second
printf 'a' | sed p | wc -c | tr -d ' '
printf 'a' | sed 'a foo'
