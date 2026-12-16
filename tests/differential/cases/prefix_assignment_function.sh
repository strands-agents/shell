# A prefix assignment on a function call applies, exported, for that call only (#361).
# Follows bash 5.2.15, which keeps an exported prefix value after the call; bash 5.3 differs (#423).
greet() { echo "hello ${NAME-nobody}"; }
NAME=world greet
echo "after: ${NAME-unset}"
f() { env | grep '^LC_X=' || echo none; }
LC_X=C f
f
V=orig
g() { V=changed; echo "in:$V"; }
V=tmp g
echo "after:$V"
k() { local V=loc; echo "in:$V"; }
V=tmp k
echo "after:$V"
r() { return 3; }
X=1 r
echo "status:$? ${X-unset}"
e() { export Z=new; }
Z=tmp e
echo "exported:${Z-unset}"
env | grep '^Z='
n() { export -n Y; }
Y=tmp n
echo "unexported:${Y-unset}"
b() { export W=inner; }
a() { b; echo "a:$W"; }
W=tmp a
echo "nested:${W-unset}"
h() { export U=new; }
c() { U=b h; echo "c:$U"; }
U=old
U=a c
echo "nested same:$U"
env | grep '^U='
o() { readonly R; }
R=tmp o
echo "readonly:$R"
q() { Q=b builtin export Q; echo "q:$Q"; }
Q=old
Q=a q
echo "builtin scope:$Q"
l() { local L=loc; L=b builtin export L; echo "l:$L"; }
L=tmp l
echo "local builtin:${L-unset}"
