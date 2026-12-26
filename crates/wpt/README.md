# Compatibility

`nw-wpt` runs parts of [web-platform-tests](https://github.com/web-platform-tests/wpt) in our own engine: tests that use testharness.js, and reftests, whose pictures are compared pixel by pixel with the differences the tests allow.

```sh
scripts/fetch-refs.sh
cargo run --release -p nw-wpt -- css/css-flexbox -v
```

A file passes if all its checks do. Not run: tests that need a driven browser, that are marked tentative, and features left out in `scripts/fetch-refs.sh`.

## CSS

| Folder | Files at first | Files now | Checks at first | Checks now |
| --- | --- | --- | --- | --- |
| css/css-cascade | 58/148 (39.2%) | 63/148 (42.6%) | 1177/1674 (70.3%) | 1277/1688 (75.7%) |
| css/css-flexbox | 916/1283 (71.4%) | 983/1283 (76.6%) | 4090/5718 (71.5%) | 4241/5718 (74.2%) |
| css/css-grid | 808/1489 (54.3%) | 958/1489 (64.3%) | 4977/11594 (42.9%) | 8041/11594 (69.4%) |
| css/css-overflow | 212/379 (55.9%) | 242/379 (63.9%) | 673/1249 (53.9%) | 779/1249 (62.4%) |
| css/css-position | 190/372 (51.1%) | 282/372 (75.8%) | 1235/1859 (66.4%) | 1452/1859 (78.1%) |
| css/css-sizing | 377/791 (47.7%) | 518/791 (65.5%) | 4625/7016 (65.9%) | 5729/7016 (81.7%) |
| css/css-text | 755/1357 (55.6%) | 878/1357 (64.7%) | 2311/4370 (52.9%) | 2535/4370 (58.0%) |
| css/css-values | 156/432 (36.1%) | 170/432 (39.4%) | 4367/9799 (44.6%) | 4571/9796 (46.7%) |
| css/css-variables | 185/248 (74.6%) | 187/248 (75.4%) | 613/777 (78.9%) | 621/777 (79.9%) |
| css/selectors | 367/460 (79.8%) | 371/460 (80.7%) | 5303/6006 (88.3%) | 5307/6006 (88.4%) |
| total | 4024/6959 (57.8%) | 4652/6959 (66.8%) | 29371/50062 (58.7%) | 34553/50073 (69.0%) |

The largest missing features: vertical writing modes, subgrid, `@scope`, `calc-size()`, `random()`, `if()`, typed `attr()` and `sibling-index()`.

## DOM and web APIs

| Folder | Files at first | Files now | Checks at first | Checks now |
| --- | --- | --- | --- | --- |
| FileAPI | 8/63 (12.7%) | 29/63 (46.0%) | 325/672 (48.4%) | 484/675 (71.7%) |
| IndexedDB | 134/224 (59.8%) | 188/224 (83.9%) | 1069/1382 (77.4%) | 1326/1401 (94.6%) |
| css/css-highlight-api | 23/137 (16.8%) | 51/137 (37.2%) | 63/206 (30.6%) | 147/263 (55.9%) |
| custom-elements | 31/208 (14.9%) | 72/208 (34.6%) | 1217/4713 (25.8%) | 3780/4704 (80.4%) |
| dom | 259/555 (46.7%) | 402/555 (72.4%) | 8091/10943 (73.9%) | 51804/57665 (89.8%) |
| domparsing | 15/91 (16.5%) | 21/91 (23.1%) | 227/2617 (8.7%) | 379/2616 (14.5%) |
| encoding | 18/53 (34.0%) | 30/53 (56.6%) | 3993/11856 (33.7%) | 11637/11855 (98.2%) |
| fetch/api | 38/159 (23.9%) | 40/159 (25.2%) | 920/2279 (40.4%) | 957/2309 (41.4%) |
| html/dom | 123/261 (47.1%) | 185/261 (70.9%) | 49476/62792 (78.8%) | 59923/62788 (95.4%) |
| html/semantics | 440/1082 (40.7%) | 580/1012 (57.3%) | 4317/8302 (52.0%) | 5272/7691 (68.5%) |
| html/webappapis | 104/319 (32.6%) | 193/319 (60.5%) | 813/1270 (64.0%) | 935/1282 (72.9%) |
| pointerevents | 7/13 (53.8%) | 7/13 (53.8%) | 348/391 (89.0%) | 348/391 (89.0%) |
| selection | 21/89 (23.6%) | 45/89 (50.6%) | 185/324 (57.1%) | 33522/33759 (99.3%) |
| shadow-dom | 109/172 (63.4%) | 124/172 (72.1%) | 2064/8836 (23.4%) | 8643/8836 (97.8%) |
| uievents | 8/17 (47.1%) | 9/17 (52.9%) | 99/122 (81.1%) | 101/122 (82.8%) |
| url | 15/33 (45.5%) | 15/33 (45.5%) | 5905/7845 (75.3%) | 5908/7845 (75.3%) |
| web-animations | 43/158 (27.2%) | 55/158 (34.8%) | 2440/4196 (58.2%) | 2687/4200 (64.0%) |
| webstorage | 17/52 (32.7%) | 36/52 (69.2%) | 1222/1320 (92.6%) | 1253/1304 (96.1%) |
| xhr | 45/142 (31.7%) | 57/142 (40.1%) | 174/570 (30.5%) | 201/577 (34.8%) |
| total | 1458/3828 (38.1%) | 2139/3758 (56.9%) | 82948/130636 (63.5%) | 189307/210283 (90.0%) |

At first `html/semantics` still had the 70 files of a proposal (`<template for>`) that is left out now. What most of the failures are about: tests that need wpt's own server (`fetch`, `xhr`, parts of `html/semantics`), XML documents (`domparsing`), scoped custom element registries, trusted types, streaming and positional HTML methods, customizable selects, internationalized domain names beyond lower case (`url`), and accumulating or grouped animations.
