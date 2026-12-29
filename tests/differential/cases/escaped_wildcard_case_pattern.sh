# An escaped wildcard in a pattern matches only itself.
case '*' in \*) echo star ;; *) echo other ;; esac
case abc in \*) echo star ;; *) echo other ;; esac
case 'a?c' in a\?c) echo question ;; *) echo other ;; esac
case abc in a\?c) echo question ;; *) echo other ;; esac
case '[ab]' in \[ab\]) echo bracket ;; *) echo other ;; esac
case a in \[ab\]) echo bracket ;; *) echo other ;; esac
case '*abc' in \**) echo star-prefix ;; *) echo other ;; esac
case abc in \**) echo star-prefix ;; *) echo other ;; esac
case '*' in [\*x]) echo member ;; *) echo other ;; esac
case b in [\*x]) echo member ;; *) echo other ;; esac
[[ '*' == \* ]] && echo cond-star
[[ abc == \* ]] || echo cond-other
