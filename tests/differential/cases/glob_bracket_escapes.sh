# Inside brackets, an escaped or quoted `!`, `^`, `]` or `-` is a member, not syntax.
touch a-1 b1; rm -f [\!a]*; ls
touch c1 z1 ./-x '!x' '^x' ']x' '[x'
echo [\!a]*; echo ["!"a]*; echo ['!'a]*; echo [\^a]*; echo [a\!]*; echo [!\!a]*
echo [a\-c]*; echo [a"-"c]*; echo [\-a]*; echo ["a-c"]*
echo [a\]b]*; echo [\]a]*; echo ["]"a]*; echo [!\]a]*
# The same characters unquoted, and an unclosed bracket.
echo [!a]*; echo [^a]*; echo [a-c]*; echo []a]*; echo [!]a]*; echo [a-]*; echo [-a]*; echo [z-a]*
echo [; echo [a; echo [a*; echo [\]; echo [x*; echo [\]*; echo [!a; echo []*
x=1; echo [\!a]$x; echo ${u:-[\!a]*}; echo ${u:-[a\-c]*}
