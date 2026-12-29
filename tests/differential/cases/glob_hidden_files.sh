# A leading dot must be matched by a typed one.
mkdir d .d; touch .env a d/.e d/f .d/g
echo *; echo ?env; echo [.]env; echo */*; echo .*; echo .e*; echo .d/*; echo */.e; echo .*/*
rm -f *; ls -a | grep env
