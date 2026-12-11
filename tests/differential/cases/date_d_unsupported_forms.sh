# known-difference: date -d doesn't parse month names, weekdays, next/last/this, zone names like EST, a zone word with an offset like UTC+2, am/pm, slash or compact dates, a lone hour, or a sign followed by a space
export TZ=UTC
for s in 'jan 5 2024' '5 jan 2024' 'January 5, 2024' '2024-01-15 monday' \
  '2024-01-15 next day' '2024-01-15 last month' '2024-01-15 this week' \
  '2024-01-15 EST' '2024-01-15 10:30 pm' 2024/01/15 01/15/2024 20240115 \
  '2024-01-15 10' '2024-01-15 + 1 day' '2024-01-15 UTC+2'; do
  date -d "$s" '+%F %T'
  echo "status=$?"
done
