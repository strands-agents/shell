# Patterns with several parts, trailing and repeated slashes, dots and links.
mkdir -p d/s e; touch x.txt d/x.txt d/s/x.txt e/y.txt; ln -s d link; ln -s none gone; ln -s x.txt file
echo */x.txt; echo */*.txt; echo */*/x.txt; echo d/*/x.txt; echo ./*.txt; echo "$PWD"/*.txt | sed "s,$PWD,,"
echo */; echo *//x.txt; echo *//; echo d//*.txt; echo */../x.txt; echo */./x.txt; echo */.; echo d/../*.txt
echo g*; echo f*; echo */none; echo x.txt/*; echo x*/; echo x*/*; echo none/*
