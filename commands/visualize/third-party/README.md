# Licence texts the staged tree lacks

Three of the 32 packages that `stage.sh` installs hold no licence file, one of them contains four libraries of other projects, and one holds a program built with Go. These are the texts, each fetched on 28 December 2026 from its project's own publication and unchanged. `stage.sh` copies this folder to `OUT/share/doc/visualize/third-party/`, and `stratum-visualize notices tree` prints the texts.

| File | For | Taken from | SHA-256 |
|---|---|---|---|
| `puppeteer-LICENSE` | `puppeteer-core` 25.19.0 and `@puppeteer/browsers` 3.3.0 (Apache-2.0) | `LICENSE` of `github.com/puppeteer/puppeteer` at `0e884d76e73b99dc6858c777162fb844e3cd1c82`, the commit the registry records as the source of both packages | `a27ca07269b3518550b2e83aed13eadd7d14d924b5864e14889b40cf227530ca` |
| `rxjs-LICENSE.txt` | rxjs in `puppeteer-core/lib/third_party/rxjs` (Apache-2.0) | `LICENSE.txt` of the npm package `rxjs` 7.8.2 | `81c407ac717813b0e3795402960e04003c7bba8ba59b621624707028531c9ade` |
| `mitt-LICENSE` | mitt 3.0.1 in `puppeteer-core/lib/third_party/mitt` (MIT) | `LICENSE` of the npm package `mitt` 3.0.1 | `1cab22f196264195a4caec8ca5630170fdde76ee8f43346e47021d087332d3b0` |
| `parsel-js-LICENSE` | parsel-js 1.2.3 in `puppeteer-core/lib/third_party/parsel-js` (MIT) | `LICENSE` of the npm package `parsel-js` 1.2.3 | `ebdbd4e6e6fda7cf71dc9f89f7a4b2eda99879f1dddc1c2e5c62c562e62c0c46` |
| `urlpattern-polyfill-LICENSE` | urlpattern-polyfill 10.1.0 in `puppeteer-core/lib/third_party/urlpattern-polyfill` (MIT) | `LICENSE` of the npm package `urlpattern-polyfill` 10.1.0 | `c7b9df332d06b323d491f98324dba24ed5b325161b081fab46e538dcb89bde81` |
| `go-LICENSE` | Go 1.26.5, whose runtime and library are inside `@esbuild/linux-x64/bin/esbuild` (BSD-3-Clause) | `https://raw.githubusercontent.com/golang/go/go1.26.5/LICENSE`; the tag `go1.26.5` names commit `c19862e5f8415b4f24b189d065ed739517c548ba` | `911f8f5782931320f5b8d1160a76365b83aea6447ee6c04fa6d5591467db9dad` |

Each npm package was downloaded from `registry.npmjs.org` and its SHA-512 compared with the one the registry publishes for that version. The versions of mitt, parsel-js and urlpattern-polyfill are the exact ones `puppeteer-core` 25.19.0 names; for rxjs it names the range `^7.8.2`, and 7.8.2 is the version taken. The copyright line in each text is the same as the one at the head of the corresponding file in `lib/third_party`: those four files do begin with their own licence and copyright lines, so the texts here repeat them in a form that can be passed on separately.

`@esbuild/linux-x64` (MIT) holds no licence file either; its text is `LICENSE.md` of the `esbuild` package staged beside it, which `stratum-visualize notices tree` prints first.

The Go version was read from the staged program itself, which holds the string `go1.26.5` once and no other release number. The program's build record also names one module, `golang.org/x/sys v0.0.0-20220715151400-c0bba94af5f8`. That module is by the Go authors under Go's licence, so `go-LICENSE` is its text too; the module's own copy of the file was not fetched.

The files here are marked `-text` in the repository's `.gitattributes`, so that no line-ending conversion changes the bytes these digests are of.
