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

# Only the tests of Node, and without the files that ours do not need: about 15 MB.
node=refs/node
[ -d $node/.git ] || git init -q $node
git -C $node sparse-checkout set --no-cone /LICENSE /test/common/ /test/parallel/ /test/fixtures/ \
  '!/test/fixtures/wpt/' '!/test/fixtures/snapshot/' '!/test/fixtures/wasi/' '!/test/fixtures/test-runner/'
git -C $node config remote.origin.url https://github.com/nodejs/node.git
git -C $node config remote.origin.promisor true
git -C $node config remote.origin.partialclonefilter blob:none
fetch node origin a10efa1a5ece922aa7b7601fb61c56805098adf7

# Only the folders that crates/wpt runs, about 85 MB of download.
wpt=refs/wpt
[ -d $wpt/.git ] || git init -q $wpt
git -C $wpt config remote.origin.url https://github.com/web-platform-tests/wpt.git
git -C $wpt config remote.origin.promisor true
git -C $wpt config remote.origin.partialclonefilter blob:none
git -C $wpt sparse-checkout set --no-cone --stdin <<'E'
/resources/*.js
/resources/*.css
/resources/testdriver*.js
/resources/webidl2/lib/webidl2.js
/css/support/
/css/reference/
/css/css-flexbox/
/css/css-grid/
!/css/css-grid/grid-lanes/
!/css/css-grid/animation/
/css/css-position/
/css/css-sizing/
/css/css-text/
!/css/css-text/i18n/
!/css/css-text/text-autospace/
!/css/css-text/word-space-transform/
!/css/css-text/text-fit/
!/css/css-text/wrap-inside/
!/css/css-text/text-group-align/
!/css/css-text/text-spacing-trim/
!/css/css-text/hanging-punctuation/
!/css/css-text/writing-system/
!/css/css-text/boundary-shaping/
/css/css-overflow/
!/css/css-overflow/line-clamp/
!/css/css-overflow/scroll-markers/
/css/selectors/
/css/css-cascade/
/css/css-variables/
/css/css-values/
/css/css-backgrounds/
/css/css-transforms/
/css/css-transitions/
/css/css-animations/
/css/css-color/
/css/css-ui/
!/css/css-ui/compute-kind-widget-generated/
!/css/css-ui/tools/
/css/css-images/
!/css/css-images/tools/
!/css/css-values/urls/
/images/*.png
/images/a.jpg
/fonts/ahem.css
/fonts/Ahem.ttf
/fonts/noto/noto-sans-v8-latin-regular.woff
/fonts/noto/NotoNaskhArabic-regular.woff2
/fonts/mplus-1p-regular.woff
/fonts/GentiumPlus-R.woff
/fonts/Scheherazade-Regular.woff
/common/blank.html
/common/reftest-wait.js
/common/rendering-utils.js
/dom/
/domparsing/
/html/dom/
!/html/dom/render-blocking/
!/html/dom/partial-updates/
/html/semantics/forms/
/html/semantics/scripting-1/
!/html/semantics/scripting-1/the-template-element/template-for/
/html/semantics/interactive-elements/
/html/webappapis/
/html/resources/
/url/
/encoding/
!/encoding/legacy-mb-*/
/FileAPI/
/IndexedDB/
/webstorage/
/custom-elements/
/shadow-dom/
!/shadow-dom/focus-navigation/reading-flow/
!/shadow-dom/reference-target/
/uievents/
/pointerevents/
/web-animations/
/xhr/
/fetch/api/
/common/*.js
/common/dummy*
/selection/
/css/css-highlight-api/
/LICENSE.md
!**/tentative/
!*.tentative.*
/interfaces/*.idl
!**/WEB_FEATURES.yml
E
fetch wpt origin 632168c802cb34916c0400998424dbe0e4f65a9e
