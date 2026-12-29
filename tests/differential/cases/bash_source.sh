# The file that a script or a sourced file is, as in the two lines most bash scripts start or end with.
mkdir -p app/lib
cat > app/lib/names.sh <<'E'
file=${BASH_SOURCE[0]}
echo "lib ${file##*/}"
[[ "${BASH_SOURCE[0]}" == "$0" ]] && echo "lib is the script"
E
cat > app/run.sh <<'E'
#!/bin/bash
dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
echo "in ${dir##*/}, from $BASH_SOURCE"
. "$dir/lib/names.sh"
main() { echo "main $1"; }
if [[ "${BASH_SOURCE[0]}" == "${0}" ]]; then
    main "$@"
fi
bash -c 'echo "string [$BASH_SOURCE]"'
echo 'echo "stdin [$BASH_SOURCE]"' | bash
E
chmod +x app/run.sh
bash app/run.sh a
./app/run.sh b
. app/run.sh c
