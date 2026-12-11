# Strings both GNU date and strands-shell reject.
export TZ=UTC
for s in xyz noon ago 'tomorrow ago' 'yesterday ago' '1 day ago ago' '5 bogus' \
  2023-02-29 2024-13-01 2024-01-15T25:00 '2024-01-15 23:59:60' \
  '2024-01-15 2024-01-16' '10:00 11:00' @ @abc @1.5.5 '@0 +1 day' +0100; do
  date -d "$s" +%F
  echo "status=$?"
done
date -d
echo "status=$?"
