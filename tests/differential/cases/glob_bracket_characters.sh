# A bracket set compares whole characters, not bytes.
# The recorder runs bash in the C locale, where a character is one byte, so set a UTF-8 one.
LC_ALL=C.UTF-8
touch éa ña za a1; rm -f [é]*; ls
echo [ñ]*; echo [!ñ]*; echo [^ñz]*; echo [a-ñ]*; echo [ñ-ö]a; echo [z-ö]*; echo *[ñz]a
: > zé; echo *[!é]; echo *[!é]?; echo ?[a-é]
case ñx in [é]*) echo match ;; *) echo no ;; esac
case ñx in [é-ö]x) echo match ;; *) echo no ;; esac
case ñx in [!é]x) echo match ;; *) echo no ;; esac
