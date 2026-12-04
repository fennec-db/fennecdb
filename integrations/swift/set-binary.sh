#!/bin/sh
# Points Package.swift's binary target at a release's XCFramework: its
# version (the release's download URL) and the zip's checksum, which
# SwiftPM holds the download to. What .github/workflows/swift-binary.yml
# writes before a release is tagged -- the tag has to name a manifest that
# already holds the checksum of the zip the release will attach.
#
#   integrations/swift/set-binary.sh 0.2.0 <checksum>
#
# The version is a release's or a candidate's, X.Y.Z or X.Y.Z-rc.N with N
# from 1, as swift-binary.yml's first step holds it and `make version`
# writes it: the tag SwiftPM fetches a candidate by is a pre-release's, and
# its zip is on that pre-release.
set -eu
[ $# -eq 2 ] || { echo "usage: $0 X.Y.Z|X.Y.Z-rc.N checksum" >&2; exit 2; }
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
python3 - "$ROOT/Package.swift" "$1" "$2" <<'EOF'
import re, sys
path, version, checksum = sys.argv[1:]
form = r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-rc\.[1-9][0-9]*)?"
if not re.fullmatch(form, version) or not re.fullmatch(r"[0-9a-f]{64}", checksum):
    sys.exit("a version X.Y.Z, or X.Y.Z-rc.N for a candidate, N from 1, and a 64-digit hex checksum")
text = open(path).read()
text, n = re.subn(r'^let release = "[^"]*"', f'let release = "{version}"', text, flags=re.M)
text, m = re.subn(r'^let checksum = "[^"]*"', f'let checksum = "{checksum}"', text, flags=re.M)
if n != 1 or m != 1:
    sys.exit("Package.swift: no `let release` or `let checksum` line")
open(path, "w").write(text)
print(f"Package.swift: FennecFFI {version}, checksum {checksum}")
EOF
