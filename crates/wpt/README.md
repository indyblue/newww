# CSS compatibility

`nw-wpt` runs parts of [web-platform-tests](https://github.com/web-platform-tests/wpt) in our own engine: tests that use testharness.js, and reftests, whose pictures are compared pixel by pixel with the differences the tests allow.

```sh
scripts/fetch-refs.sh
cargo run --release -p nw-wpt -- css/css-flexbox -v
```

A file passes if all its checks do. Not run: tests that need a driven browser, that are marked tentative, and features left out in `scripts/fetch-refs.sh`.

| Folder | Files at first | Files now | Checks at first | Checks now |
| --- | --- | --- | --- | --- |
| css/css-cascade | 58/148 (39.2%) | 63/148 (42.6%) | 1177/1674 (70.3%) | 1277/1688 (75.7%) |
| css/css-flexbox | 916/1283 (71.4%) | 984/1283 (76.7%) | 4090/5718 (71.5%) | 4242/5718 (74.2%) |
| css/css-grid | 808/1489 (54.3%) | 958/1489 (64.3%) | 4977/11594 (42.9%) | 8041/11594 (69.4%) |
| css/css-overflow | 212/379 (55.9%) | 242/379 (63.9%) | 673/1249 (53.9%) | 779/1249 (62.4%) |
| css/css-position | 190/372 (51.1%) | 281/372 (75.5%) | 1235/1859 (66.4%) | 1451/1859 (78.1%) |
| css/css-sizing | 377/791 (47.7%) | 518/791 (65.5%) | 4625/7016 (65.9%) | 5729/7016 (81.7%) |
| css/css-text | 755/1357 (55.6%) | 878/1357 (64.7%) | 2311/4370 (52.9%) | 2535/4370 (58.0%) |
| css/css-values | 156/432 (36.1%) | 169/432 (39.1%) | 4367/9799 (44.6%) | 4569/9796 (46.6%) |
| css/css-variables | 185/248 (74.6%) | 185/248 (74.6%) | 613/777 (78.9%) | 613/777 (78.9%) |
| css/selectors | 367/460 (79.8%) | 371/460 (80.7%) | 5303/6006 (88.3%) | 5307/6006 (88.4%) |
| total | 4024/6959 (57.8%) | 4649/6959 (66.8%) | 29371/50062 (58.7%) | 34543/50073 (69.0%) |

The largest missing features: vertical writing modes, subgrid, `@scope`, `calc-size()`, `random()`, `if()`, typed `attr()` and `sibling-index()`.
