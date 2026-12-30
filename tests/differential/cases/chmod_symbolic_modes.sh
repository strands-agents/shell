touch f
for mode in 755 -x +x -w +w -rw 644 u-x,g-x -r =rw +rwx a+w; do
  chmod "$mode" f
  stat -c "$mode %a" f
done
umask 077
chmod 600 f
chmod +x f
stat -c '%a' f
chmod -- -x f
stat -c '%a' f
umask 022
touch g
chmod 666 f g
chmod -w f g 2>/dev/null
echo "$? $(stat -c '%a' f g)"
chmod 755 f
chmod -w f
echo "$? $(stat -c '%a' f)"
chmod 644 -x 2>/dev/null
echo "$?"
chmod -x,+w f
echo "$? $(stat -c %a f)"
