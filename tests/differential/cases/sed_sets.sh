printf '%s\n' 'C:\a\b' | sed 's/[^\\/]*$//'
printf '%s\n' 'a\b/c' | sed 's/[\\/]/_/g'
printf '%s\n' 'a\b|c' | sed 's|[\|]|_|g'
printf '%s\n' 'a\b.c' | sed 's/[\.]/_/g'
printf '%s\n' 'C:\new' | sed 's/[\\n]/_/g'
printf '%s\n' 'a\]b' | sed 's/[\]]/_/'
printf 'a\tt\\\n' | sed 's/[\t]/_/'
printf '%s\n' 'a-b+c' | sed 's/[+--]/_/g'
printf '%s\n' 'a-b' | sed 's/[[.-.]]/_/'
printf '%s\n' 'a-c^' | sed 's/[]^-]/_/g'
printf '%s\n' 'foo' | sed 's/o/[&]/;/f/s//(&)/'
echo 'foo' > f
sed -i '/foo/s//[\1]/' f 2>/dev/null || cat f
