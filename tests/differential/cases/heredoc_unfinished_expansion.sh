# compare: stdout, status-class, stderr-presence
cat <<EOF
built: $(echo today # the date)
second line
EOF
echo "not lost: $?"
cat <<EOF
a $ sign, $5.00 and ${unset}
EOF
cat <<EOF
${open
EOF
