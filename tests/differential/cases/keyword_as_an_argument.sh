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
