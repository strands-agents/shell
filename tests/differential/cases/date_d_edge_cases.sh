# date -d edge cases: fraction rounding, range limits, years outside 0-9999.
export TZ=UTC
for s in @-1.9999999999 @-1.0000000001 @1.9999999999 @-62200000000 \
  @67768036191676799 @-67768040609740800 '2024-01-15 99999999 years'; do
  date -d "$s" '+%F %T.%N|%Y|%y|%D'
done
for s in @1. @999999999999999999 @67768036191676800 @-67768040609740801 \
  '99999999999999 days' 2147485548-01-01; do
  date -d "$s" +%F
  echo "status=$?"
done
