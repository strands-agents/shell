# In a word that mixes quoted and unquoted wildcards, only the unquoted ones expand.
touch 'report?' 'report?x' reportA other; name='report?'
echo "$name"*
rm -f "$name"*; ls
mkdir '[id]' i; touch '[id]/a' i/b
rm -rf "[id]"/*; ls i '[id]'
touch '*' '*x' a1 b1 '[ab]z' 'a?'
echo \**; echo '*'*; echo [\*]; echo a'?'*
echo [ab]*; echo "[ab]"*; echo ["a-b"]1; echo [a-b]1
