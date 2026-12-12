# date -d relative items and keywords anchored to an absolute date, so the
# output doesn't depend on the clock.
export TZ=UTC
for s in '2024-01-31 +1 month' '2024-02-29 +1 year' '2024-12-31 +1 day' \
  '2024-01-15 1 day ago' '2024-01-15 -2 hours' '2024-01-15 3 fortnights' \
  '2024-01-15 10 min' '2024-01-15 1 week ago' '2024-01-15 -1 days ago' \
  '2024-01-15 1 day 2 hours ago' '2024-01-15 +1day' '2024-01-15 tomorrow' \
  '2024-01-15 yesterday' '2024-01-15 today' '2024-01-15 now' '2024-01-15 week' \
  '1 hour ago 2024-01-15' '2024-01-15 10:00 +1 day' '@0 '; do
  date -d "$s" '+%F %T'
done
# Without a time of day, a date, a lone zone or an empty string means midnight.
date -d UTC +%T
date -d Z +%T
date -d '' +%T
