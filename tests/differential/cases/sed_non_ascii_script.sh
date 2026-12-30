printf 'é\nb\nc\n' | sed 's/é/e/;2d'
printf 'é\nb\n' | sed -e 's/é/e/' -e '2a tail'
