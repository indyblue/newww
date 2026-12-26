# CSS compatibility

`nw-wpt` runs parts of [web-platform-tests](https://github.com/web-platform-tests/wpt) in our own engine: tests that use testharness.js, and reftests, whose pictures are compared pixel by pixel with the differences the tests allow.

```sh
scripts/fetch-refs.sh
cargo run --release -p nw-wpt -- css/css-flexbox -v
```

A file passes if all its checks do. Not run: tests that need a driven browser, that are marked tentative, and features left out in `scripts/fetch-refs.sh`.

| Folder | Files at first | Checks at first |
| --- | --- | --- |
| css/css-cascade | 57/148 (38.5%) | 952/1441 (66.1%) |
| css/css-flexbox | 916/1283 (71.4%) | 4090/5718 (71.5%) |
| css/css-grid | 807/1489 (54.2%) | 4976/11594 (42.9%) |
| css/css-overflow | 212/379 (55.9%) | 673/1249 (53.9%) |
| css/css-position | 189/372 (50.8%) | 1234/1859 (66.4%) |
| css/css-sizing | 376/791 (47.5%) | 4623/7016 (65.9%) |
| css/css-text | 760/1357 (56.0%) | 2316/4370 (53.0%) |
| css/css-values | 157/432 (36.3%) | 4369/9799 (44.6%) |
| css/css-variables | 184/248 (74.2%) | 612/777 (78.8%) |
| css/selectors | 369/460 (80.2%) | 5305/6003 (88.4%) |
| total | 4027/6959 (57.9%) | 29150/49826 (58.5%) |
