# compare: stdout, status
try() { "$@" 2>/dev/null; echo "$* -> $?"; }
echo x > x; ln -s x l; ln -s x m
try mv l x
try mv l m
ls -l m | cut -c1
try mv x m
cat m; ls
echo text > README.md; ln -s README.md readme.md
try mv readme.md README.md
cat README.md
