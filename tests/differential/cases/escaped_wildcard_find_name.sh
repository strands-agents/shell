# `find -name \*.toml` gets the pattern, with one and with several top-level matches.
mkdir sub
touch a.toml sub/c.toml
find . -name \*.toml | sort
touch b.toml
find . -name \*.toml | sort
