#!/bin/sh
# Print Haul's desktop entry (from stdin) offering "Open with Haul" only for
# the package files this system can install.
#   deb   keep .deb, drop .rpm      rpm   keep .rpm, drop .deb
#   none  AppImages only            all   leave the entry as it is
deb='application\/vnd\.debian\.binary-package;'
rpm='application\/x-rpm;'
case "$1" in
    deb) exec sed "s/$rpm//" ;;
    rpm) exec sed "s/$deb//" ;;
    none) exec sed "s/$deb//; s/$rpm//" ;;
    all) exec cat ;;
    *) echo "usage: desktop-entry.sh deb|rpm|none|all < entry" >&2; exit 2 ;;
esac
