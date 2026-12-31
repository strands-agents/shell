# compare: stdout, status
echo "$(cat <<'EOF'
Fix the parser

1) don't stop here
2) or "here (
EOF
)"
x=$(cat <<EOF
a) echo not a command
EOF
)
echo "$x"
y=$(cat <<-EOF
	b) $(echo nested ')')
	EOF)
echo "$y"
echo "$(cat <<-"f("
	it's "$HOME", in double quotes

	1) blank line
	f()"
echo $(case x in (x) { echo a; } esac) $(case x in x) case y in y) echo b ;; esac esac)
echo $(case x in x) if true; then for i in c; do echo $i; done fi esac) $(case x in x) (echo d) esac)
echo $(case a in a) echo esac ;; b) :;; esac)
printf 'f(x)\ng(x)\n' > f
echo "$(grep -Fc 'f(' f) $(grep -F ')' f) $(echo \)) $(echo ")")"
echo $(case b in a) echo A ;; (b) echo "B)" ;; esac; echo case esac)
echo $( (case x in x) echo in a subshell ;; esac) )
echo $(case a in (case|if) echo wrong ;; case) echo wrong ;; (*) echo "right)" ;; esac)
echo $(case x in esac; echo no patterns)
echo $(case in in in) echo in ;; esac)
echo $(echo one # it's a comment :)
echo two)
echo $(f() { echo "f: $1)"; }; f 'a(')
echo $(function g { case x in x) echo "g)" ;; esac; }; g)
echo $([[ ( a == a ) ]] && echo yes)
echo "$(echo "$(echo "$(echo '(((')")")"
echo $(echo $((2 * (3 + 4))) `echo ')'`)
echo "${unset:-$(echo '}(')}"
cat <<EOF
$(echo 'in a here-document )')
EOF
{ cat <<EOF
EOF)
EOF
}
echo "[$(echo ${unset[$((${#unset[@]} + 1))]})]"
