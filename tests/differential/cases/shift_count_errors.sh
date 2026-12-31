set -- a b c
shift abc; echo "$? $#"
shift 1x; echo "$? $#"
shift -1; echo "$? $#"
shift ''; echo "$? $#"
shift 99999999999999999999; echo "$? $#"
shift ' 1'; echo "$? $# $1"
shift -- 1; echo "$? $# $1"
shift -0; echo "$? $#"
f() { shift x; echo "f $? $#"; }; f p q
nl='
'
set -- a b c
shift "1$nl"; echo "$? $#"
shift "${nl}1 	"; echo "$? $# $1"
