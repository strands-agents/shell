printf 'bob 3 x\namy 3 y\ncat 1 z\namy 10 w\n' > t.txt
# a later key decides between lines that are equal so far
sort -k2,2n -k1,1 t.txt
sort -k1,1r -k2,2n t.txt
# a key can start and end inside a field
printf 'a-20\nb-03\nc-11\n' | sort -k1.3
printf 'x91\ny12\nz11\n' | sort -k1.2,1.2 -s
# digits that no number type can hold
printf '100000000000000000002\n100000000000000000001\n' | sort -n
printf '%s\n' '-2 a' '1.5 b' '1.25 c' '-10 d' | sort -n
printf 'b\na\nb\nb\na\nc\n' | sort | uniq -c | sort -rn | tr -s ' '
