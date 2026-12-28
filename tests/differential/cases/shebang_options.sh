# Options on a `#!/bin/sh` line apply to the script (#375).
printf '#!/bin/sh -e\nfalse\necho not reached\n' > e.sh
printf '#!/bin/sh -u\necho "${1}"\necho "$NOPE"\necho not reached\n' > u.sh
printf '#!/bin/sh -ex\necho traced\nfalse\necho not reached\n' > ex.sh
printf '#!/bin/sh +e\nfalse\necho reached\n' > plus.sh
printf '#!/bin/sh -\necho dash\n' > dash.sh
printf '#!/bin/sh -z\necho not reached\n' > bad.sh
chmod +x ./*.sh
./e.sh; echo "e=$?"
./u.sh arg; echo "u=$?"
./ex.sh; echo "ex=$?"
set -e
./plus.sh; echo "plus=$?"
set +e
./dash.sh; echo "dash=$?"
./bad.sh; echo "bad=$?"
false
echo "parent continues"
