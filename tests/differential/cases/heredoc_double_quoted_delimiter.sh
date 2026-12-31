v=val
cat <<"EOT"
simple $v

after a blank line
EOT
{ cat; } <<-"end of it"
	group $v
	end of it
cat <<""E'O'T
in parts $v
EOT
echo "$(cat <<"EOT"
it's ) $v
EOT
)" and more
