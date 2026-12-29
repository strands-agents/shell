printf 'echo "$# $1"\n' > s
bash s a b
sh < s
cat s | bash -s x
bash -c 'echo "$0 $1"' name a
bash -c -e 'false; echo no'; echo "errexit $?"
bash -euo pipefail -c 'false | true; echo no'; echo "pipefail $?"
for line in '#!/bin/sh' '#!/bin/bash' '#!/usr/bin/env sh' '#!/usr/bin/env bash' '#!/bin/sh -e' '#!/bin/bash -e' ''; do
    printf '%s\nfalse\necho "$1"\n' "$line" > t
    chmod +x t
    ./t ran; echo "[$line] $?"
done
