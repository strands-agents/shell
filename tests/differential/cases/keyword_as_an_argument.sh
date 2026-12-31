if true; then
  echo Logging in
  echo what to do
  echo first this then
  echo or else
  echo {
  echo wow !
  echo end
fi
f() {
  cat <<in
body
in
  echo f in
  echo "$1"
}
f x
function g {
  echo g
}
g
for x in
do
  echo never
done
for x in a \
  b
do
  case $x in
    a)
      echo in
      echo a ;;
    in | b) echo b
  esac
done
echo $(for z in case esac { b; do echo "$z)"; done)
for y do
  echo "$y"
done
echo $(
  echo one in
  echo two
)
while
  false
do
  :
done
if
  true
then
  echo done
fi
case b in
  a | b)
    echo two lines ;;
esac
case in in
  in) echo in in ;;
esac
if true; then
  (echo a) | echo or else what
  echo then this
fi
for i in 1; do { echo a; } | echo do done fi; done
case a in a) (echo a) | cat ;; esac
(echo a) | cat | if true; then cat; fi
