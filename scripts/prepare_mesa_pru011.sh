#!/usr/bin/env bash
# Administrative setup for disposable MSYS2 on a Windows Actions runner.
# Installs nothing into the OS or the runner MSYS2. Downloads and verifies packages,
# and stages their UCRT64 DLLs app-locally under the supplied runner temp directory.
set -euo pipefail

work="$(cygpath -au "$1")"
evidence="$(cygpath -au "$2")"
runner="$(cygpath -au "${RUNNER_TEMP:?requires a disposable GitHub hosted runner}")"
case "$work" in "$runner"/*) ;; *) echo 'Mesa work must stay in RUNNER_TEMP' >&2; exit 2 ;; esac
case "$evidence" in "$runner"/*) ;; *) echo 'Mesa evidence must stay in RUNNER_TEMP' >&2; exit 2 ;; esac
[ ! -e "$work" ]
mkdir -p "$work"/{db,packages,keyring,unpacked} "$evidence"
chmod 700 "$work/keyring"

pkg=mingw-w64-ucrt-x86_64-mesa
version=26.3.1-1
official=https://repo.msys2.org/mingw/ucrt64
pin=8085a7a6acd2e5109c7fbbb8e00781f79a30a4a723197a3fe97d60f8f15be307
conf="$work/pacman.conf"
cat >"$conf" <<CONF
[options]
Architecture = x86_64
SigLevel = Required DatabaseOptional
GPGDir = $work/keyring
[ucrt64]
Server = $official
CONF

# Trust roots are the vendor's keyring shipped with the official runner image.
# Neither the runner's keyring nor its pacman database is edited.
sha256sum /usr/share/pacman/keyrings/msys2.gpg >"$evidence/mesa-vendor-keyring.sha256"
pacman-key --gpgdir "$work/keyring" --init
pacman-key --gpgdir "$work/keyring" --populate msys2
pac=(pacman --config "$conf" --dbpath "$work/db" --cachedir "$work/packages" --logfile "$work/pacman.log")
"${pac[@]}" -Sy --noconfirm
"${pac[@]}" -Sp --print-format '%n %v %l' "$pkg=$version" >"$evidence/mesa-package-resolution.txt"
"${pac[@]}" -Sw --noconfirm "$pkg=$version"
printf '%s  %s\n' "$pin" "$work/packages/$pkg-$version-any.pkg.tar.zst" | sha256sum -c

printf 'source\tversion\tsha256\n' >"$evidence/mesa-packages.tsv"
shopt -s nullglob
for file in "$work/packages/"*.pkg.tar.zst; do
    name="${file##*/}"
    url="$official/$name"
    # Detached signatures are verified against the vendor's trusted MSYS2 keyring.
    curl --fail --silent --show-error --location --retry 2 --max-time 45 "$url.sig" --output "$file.sig"
    # pacman already verifies the repo signature and package integrity. Check
    # the detached signature again with GnuPG's read-only verification command
    # against the same initialized vendor trust database.
    gpg --homedir "$work/keyring" --batch --no-tty --no-auto-key-retrieve \
        --no-auto-check-trustdb --status-fd 1 --verify "$file.sig" "$file" \
        >"$work/signature-current.log" 2>&1
    cat "$work/signature-current.log" >>"$evidence/mesa-signatures.log"
    grep -q '^\[GNUPG:\] VALIDSIG ' "$work/signature-current.log"
    grep -Eq '^\[GNUPG:\] TRUST_(FULLY|ULTIMATE) ' "$work/signature-current.log"
    hash="$(sha256sum "$file" | cut -d ' ' -f1)"
    ver="$(tar -xOf "$file" .PKGINFO | awk -F ' = ' '$1 == "pkgver" { print $2 }')"
    [ -n "$ver" ]
    printf '%s\t%s\t%s\n' "$url" "$ver" "$hash" >>"$evidence/mesa-packages.tsv"
    tar -tf "$file" | awk '/^ucrt64\/bin\/[[:alnum:]_.+-]+[.]dll$/ {print}' >"$work/staged-members.txt"
    if [ -s "$work/staged-members.txt" ]; then
        tar --no-same-owner --no-same-permissions -xf "$file" -C "$work/unpacked" -T "$work/staged-members.txt"
    fi
done
[ -f "$work/unpacked/ucrt64/bin/opengl32.dll" ]
[ -f "$work/unpacked/ucrt64/bin/libgallium_wgl.dll" ]
( cd "$work/unpacked/ucrt64/bin" && sha256sum -- ./*.dll ) >"$evidence/mesa-dlls.sha256"
