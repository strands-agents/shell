# The same rules in a `case` pattern and in `[[ ]]`.
t() { case $1 in [\!a]*) echo yes ;; *) echo no ;; esac; }
t b; t a; t '!'
case b in ["!"a]) echo yes ;; *) echo no ;; esac
case b in [a\-c]) echo yes ;; *) echo no ;; esac
case b in ["a-c"]) echo yes ;; *) echo no ;; esac
case - in [a\-c]) echo yes ;; *) echo no ;; esac
case ']' in [a\]b]) echo yes ;; *) echo no ;; esac
case b in [\^a]) echo yes ;; *) echo no ;; esac
case b in [!a]) echo yes ;; *) echo no ;; esac
case b in [a-c]) echo yes ;; *) echo no ;; esac
[[ b == [\!a] ]] && echo yes || echo no
# Outside brackets these escapes stay plain text.
case 'a-b!c]' in a\-b\!c\]) echo yes ;; *) echo no ;; esac
echo a\-b \!x x\] \^y; echo [x]\-y
