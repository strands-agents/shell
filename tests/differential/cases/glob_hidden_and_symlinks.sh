mkdir -p d/.dot d/sub .top
touch a .b d/f d/.h d/sub/g
ln -s d link
echo *
echo .b* .t*
echo d/* d/.h*
echo */f
echo */sub/*
