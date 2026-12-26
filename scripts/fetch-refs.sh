#!/bin/sh
# Fetches the reference material tests use into refs/. The build does not need it.
set -eu
cd "$(dirname "$0")/.."
fetch() {
  dir=refs/$1
  [ -d "$dir/.git" ] || git init -q "$dir"
  git -C "$dir" fetch -q --depth 1 "$2" "$3"
  git -C "$dir" checkout -q FETCH_HEAD
  echo "$dir $3"
}
fetch quickjs https://github.com/bellard/quickjs.git 05ea3cca30c3219fa6fa279ddddad37bb1b6c40f
fetch test262 https://github.com/tc39/test262.git 3bdf15a6e251c469fea90cc613486b84272785a7
fetch html5lib-tests https://github.com/html5lib/html5lib-tests.git c5495c539ca8a79c3c5107f5f14010bcff9a35d5
