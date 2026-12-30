# Nested compound commands run, and leaving them early any number of times doesn't use them up.
if :; then for i in 1; do case $i in 1) echo nested;; esac; done; fi

leave() { for i in 1 2; do if :; then return 3; fi; done; }
n=0
while [ $n -lt 100 ]; do
  leave
  for i in 1 2; do if :; then continue; fi; done
  while :; do { if :; then break; fi; }; done
  n=$((n + 1))
done
echo "$n"

find . -name . -type d -exec echo {} \;
