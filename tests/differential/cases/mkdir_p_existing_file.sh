# mkdir -p fails on an operand that exists but isn't a directory (#372).
echo x > f
ln -s f l
mkdir d
ln -s d ld
mkdir -p f && echo made
echo "rc=$?"
mkdir -p l && echo made
echo "rc=$?"
mkdir -p f/ && echo made
echo "rc=$?"
mkdir -p d ld d/ && echo ok
[ -f f ] && [ ! -d l ] && echo still-files
ls
