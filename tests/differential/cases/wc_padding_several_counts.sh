# known-difference: pads each count to seven columns with no separator when it prints several counts or reads several files
printf 'a b\nc d e\n' > f.txt
printf 'x\n' > g.txt
wc f.txt
wc -lw < f.txt
wc -l f.txt g.txt
