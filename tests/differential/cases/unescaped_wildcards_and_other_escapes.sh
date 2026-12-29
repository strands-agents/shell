# Unescaped wildcards expand, quoted ones do not, and other escapes keep their meaning.
touch one.txt two.txt 'a b' '$x'
echo *.txt o?e.txt
echo '*.txt' "*.txt" 'o?e.txt' "[ab]"
p='*.txt'; echo $p "$p"
echo ${unset:-*.txt}
printf '<%s>' a\\b a\ b \$x \"q\" \'q\' \a \; \( \] \#; echo
echo one\
two
ls a\ b \$x
echo \
  next
echo "\*" "\$x" "\\"
case 'a\b' in a\\b) echo backslash ;; *) echo other ;; esac
case abc in a*) echo glob ;; *) echo other ;; esac
case abc in "a*") echo glob ;; *) echo quoted ;; esac
mkdir d; touch d/a.txt b1; t=d; echo $t/*.txt
x='*.txt b'; echo $x\*
