#!/bin/sh
# Print Haul's desktop entry (from stdin) offering "Open with Haul" only for
# the package files this system can install.
#   deb     keep .deb, drop .rpm and Arch packages
#   rpm     keep .rpm, drop .deb and Arch packages
#   pacman  keep Arch packages (.pkg.tar.*), drop .deb and .rpm
#   none    AppImages only            all   leave the entry as it is
deb='application\/vnd\.debian\.binary-package;'
rpm='application\/x-rpm;'
alpm='application\/x-alpm-package;'
case "$1" in
    deb) exec sed "s/$rpm//; s/$alpm//" ;;
    rpm) exec sed "s/$deb//; s/$alpm//" ;;
    pacman) exec sed "s/$deb//; s/$rpm//" ;;
    none) exec sed "s/$deb//; s/$rpm//; s/$alpm//" ;;
    all) exec cat ;;
    *) echo "usage: desktop-entry.sh deb|rpm|pacman|none|all < entry" >&2; exit 2 ;;
esac
