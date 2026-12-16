seq -f '%1+f' 1; echo "status $?"
seq -f '%5-f' 1; echo "status $?"
seq -f '%.2+f' 1; echo "status $?"
seq -f '%1.2.3f' 1; echo "status $?"
seq -f '%.2.f' 1; echo "status $?"
seq -f '%05.1f|' 1
seq -f '%-08.3f|' 1
seq -f '%+-#08.2f|' 1
seq -f '%.f' 1
