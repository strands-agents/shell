# Only fields the virtual filesystem reports like Linux: size, type, mode,
# name and modification time.
printf 12345 > file.txt
: > empty
mkdir d
chmod 640 file.txt
touch -d 2020-01-01T00:00:00.5Z file.txt
stat -c '%n|%s|%F|%a|%A' file.txt empty
stat -c '%n|%F|%a|%A' d
stat -c '%5s|%-5s|%05s|%+s|% s|%+06s|%#a|%#f|%.3a|%05.3a|%-05.3a|' file.txt
stat -c '%.3n|%5.3n|%-6.1n|%.2F|%.4y|' file.txt
stat -c '%Y|%.Y|%.3Y|%.0Y|%012.0Y|%.12Y|' file.txt
stat -c '%-12.2Y|%14.2Y|%-14.2Y|%020.2Y|%+13.2Y|% -15.2Y|%0-15.2Y|%3.2Y|%-20.12Y|' file.txt
stat -c '100%' file.txt
stat --printf '%s\n' file.txt
stat -c 'a%5%b' file.txt
echo "status $?"
stat -c '%-%' file.txt
echo "status $?"
stat -c '%.%' file.txt
echo "status $?"
