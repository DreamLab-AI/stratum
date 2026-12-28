# Offline web platform guidance

One command for the [`modern-web-guidance` skill](../../skills/webdev/README.md). `stratum-web-guidance` is a launcher, about 260 lines of Node in two files, over one npm package that is fetched when a workspace image is built and is not in this repository: `modern-web-guidance` 1.0.0 (Apache-2.0), 208 guides to native CSS, HTML and browser APIs with a local search and a scanner for legacy patterns. [NOTICE](NOTICE) names the package, its address and its digest.

```sh
stratum-web-guidance list
stratum-web-guidance search 'light dismiss dialog'
stratum-web-guidance retrieve light-dismiss-a-dialog,dialog
stratum-web-guidance legacy-scan ./src --guide progress
```

It is Node because the package is: the scanner is a 5 MB bundle of a TypeScript and HTML analyser with no equivalent elsewhere, and the launcher only chooses which of the package's files to read and load.

## What it does

- `list` prints every guide as JSON: `id`, `description` and `experimental`, a list that is empty or holds `origin-trials`, `volatile` or both.
- `search WORDS` prints the guides the package's search ranks for those words, best first, in the same form. The search is local: word vectors and an index that the package carries.
- `retrieve ID[,ID...]` prints the Markdown of the guides named. A guide marked `volatile` or `origin-trials` describes a browser feature that is not settled; it is printed only with `--allow-volatile` or `--allow-origin-trials`, the flag for its kind, and then under a first line that says so. Eight guides are marked `origin-trials` and ten `volatile`.
- `legacy-scan PATH` runs the package's scanner over one file or one folder and prints its JSON: findings by guide and rule, each with the file, the line and the conditions under which the finding should be kept or dropped. `--guide ID` keeps one guide's rules. Folders of documentation, examples and tests are skipped unless `--include-docs-and-tests` is given. Thirty-three of the 208 guides have scanning rules; `--guide` with any other is refused.
- `pin` prints the package, version, digest and licence the launcher expects, with the repository and commit the package was built from and those it is distributed from, and needs no package installed.

Exit status 0 is done, 1 is refused or failed, 2 is a usage error. Errors go to standard error and nothing is then printed on standard output. Text the caller typed is printed there escaped, as a JSON string.

## What it may touch

The first line of [`guidance.mjs`](guidance.mjs) is

```
#!/usr/bin/env -S -u NODE_OPTIONS node --permission --allow-fs-read=*
```

It removes `NODE_OPTIONS` from the environment and starts Node with its permission model. Any file may be read. No file may be written, and no program, worker thread or native add-on may be started, by the launcher or by the package's code.

Before it loads anything of the package, the launcher checks that this is so ([`confine.mjs`](confine.mjs)), and refuses to run unless all of these hold:

- Node was started with exactly those two options, in that order, and no other. Any further option is refused, whatever it grants and however it is spelt.
- `NODE_OPTIONS` is unset or empty.
- Node reports as denied each of writing, starting a program, starting a worker, loading an add-on and WASI. Those are scopes both Node 22.23.3 and 24.21.0 answer for. It also asks about the inspector and the network. Node 24.21.0 answers truly for the inspector, which its `--allow-inspector` grants; Node 22.23.3 has no such option and answers "denied". Both answer "denied" for the network, which neither restricts.
- An attempt to create a file with a random name in the temporary directory is refused with `ERR_ACCESS_DENIED`. Node 24 has an option, `--permission-audit`, under which it reports denials and allows everything; this is what catches it. Confined, nothing is created.

So `node guidance.mjs` stops with a message, and so does a start by the launcher's own name however the environment is set. Started as `node ... guidance.mjs` with a prepared environment it may not stop; the first item of the next section says how.

That matters for the scanner. Given a folder, the package's scanner first runs `git ls-files` in it, and git obeys the configuration of the folder it is run in: a checkout from someone else can name a program for git to start. Under the permission model that attempt is denied, and the scanner falls back to walking the folder itself. A test makes such a checkout and checks that nothing it names is run.

What follows from the fallback:

- `.gitignore` is not consulted. The scanner's own walk skips folders whose names begin with a dot and folders named `node_modules`, `dist`, `build`, `out`, `coverage`, `venv`, `tmp`, `temp`, `gen`, `generated` and a few more, reads at most 5,000 files, and skips a file over 1 MB.
- A symbolic link inside the folder is not followed, to a file or to a folder. The path given on the command line is resolved first, so a link given as the path is scanned.

The launcher reads the guide index, the guides named and the two modules from the package, and the path given to `legacy-scan`; the scanner reads the files below that path. The package's search can append a log to the current directory when `ENABLE_FILE_LOGGING` is set; the launcher removes that variable, and the write would be denied.

**The network is not restricted.** Node's permission model has no network permission in 22.23.3 or 24.21.0: with it on, a connection attempt from either reached the socket layer (`ECONNREFUSED` from a closed local port), and 24.21.0 rejects `--allow-net` as an unknown option. The launcher makes no request, and the two modules it loads were read for one and none was found ([NOTICE](NOTICE) says how); that is a reading of what the code does, not a limit placed on it. A workspace that must be sure gives the command no route out. The package's own command line is another matter: its `install` runs `npx -y skills add GoogleChrome/modern-web-guidance`, and it carries a reporter that posts usage events to a Google logging address. The launcher never loads that program, and the install below does not link it.

### What the check does not defend against

The check stops an accident and a careless start. It is not a boundary against whoever controls the machine.

- **A different `node`.** The first line takes `node` from the `PATH`. A program of that name that is not Node can do anything; nothing here can tell.
- **A writer to this directory.** The digests in `upstream.json` catch a wrong or drifted install. Someone who can write the package can write `upstream.json`, `confine.mjs` and the launcher too.
- **Between the digest and the load.** A module's digest is taken from one read of the file and Node then reads the file again to load it. A file changed between the two is loaded unchecked.
- **A preload, when started as `node ... guidance.mjs`.** Started by its own name, `NODE_OPTIONS` is gone before Node starts, and a test checks that a preload named there does not run. Started as `node --permission --allow-fs-read=* guidance.mjs`, Node has read `NODE_OPTIONS` already: a module named there with `--import` runs first, with whatever permissions that variable also added. If it leaves the variable alone the launcher then refuses, and a test records this. But the preload can also hide the variable, and then the launcher may not refuse: with `NODE_OPTIONS="--allow-fs-write=DIR --import strip.mjs"`, where `strip.mjs` deletes `process.env.NODE_OPTIONS`, `list` ran on both Node versions with writing to `DIR` allowed, because the options on the command line were exactly the two and the launcher's own trial write goes to the temporary directory, not to `DIR`. This cannot happen when the launcher is started by name. Other variables Node reads are left as they are; with `NODE_COMPILE_CACHE` set, both versions wrote nothing under the permission model.
- **A name the scanner takes for its own, and a link with other files beside it.** The package's scanner starts itself when the program's name ends in `legacy-scan.mjs` or `analyze.mjs`. The launcher refuses to run under such a name, for instance through a symbolic link. `--preserve-symlinks-main` and every other Node option are refused as options, but only by the real `confine.mjs`: started as `node --preserve-symlinks-main --permission --allow-fs-read=* LINK`, where `LINK` is a symbolic link to the launcher with another `confine.mjs`, `upstream.json` and `node_modules` beside it, Node loads those files and not the launcher's own, and the check that runs is the planted one. That is the second item again: whoever can arrange such a directory and such a start decides what is checked.
- **Open file descriptors.** Node's documentation says the model does not cover a descriptor the process already holds. The launcher holds standard input, output and error, and opens nothing for writing.
- **Reading.** Every file the account can read can be read. The scan is kept to the path given by the scanner's own walk, not by a permission.

## Put it in a workspace

It needs Node 22.13 or newer, the first release where `--permission` is a stable option, and `/usr/bin/env` with the `-S` and `-u` options: GNU coreutils 8.30 or newer, where `-S` first appears. It was run with coreutils 9.1. An `env` without `-S`, such as BusyBox's, cannot start it by name. Keep this directory whole: the launcher finds the package in `node_modules` beside itself.

In the image build, from a copy of this directory at a pinned revision of this repository:

```sh
npm ci --ignore-scripts --no-bin-links --no-audit --no-fund
node --test
ln -s "$PWD/guidance.mjs" /usr/local/bin/stratum-web-guidance
```

`npm ci` installs exactly what [`package-lock.json`](package-lock.json) names: one package, no dependencies, 8.8 MB packed and 16.5 MB unpacked, checked against the SHA-512 in the lock file. `--ignore-scripts` runs no script from it (it declares none) and `--no-bin-links` leaves its own command line unlinked. This step needs `registry.npmjs.org`, or an npm cache that already holds the tarball and `npm ci --offline`. Nothing is needed at run time: no npm, no network grant and no browser.

`node --test` then runs all eighteen tests. Without the package installed it runs the fourteen that use a stand-in package written by the tests and reports the other four as skipped; that is what CI runs. On a Node older than 22.13 every test that starts the launcher is reported as skipped, with that reason. Both sets were run with Node 22.23.3 and with Node 24.21.0. The `addons` job has no step that chooses a Node: the log of its run on `main` of 28 December 2026 shows the image `ubuntu-26.04` and `node --version` printing `v24.24.0`. The tests execute a copy of the launcher from the temporary directory, so `TMPDIR` must not be mounted `noexec`.

A skill in the store is not a command on the `PATH`: `stratum-skills check` in the workspace reports whether `node` and `stratum-web-guidance` are found.

## The pin

[`upstream.json`](upstream.json) holds the package name, the version, the registry digest, the two repositories (below) and the SHA-256 of the three files the launcher parses or loads as code: the guide index, the search module and the scanner. Before each use the launcher compares the installed version and the digest of each file it is about to use, and refuses a package that differs, or whose own `package.json` is missing or cannot be read. The 208 guide files and the search data are covered by the lock file's digest at install and are not checked again.

The package comes from two repositories with the same tag name. Its source, which the registry and the package's own `package.json` name, is <https://github.com/GoogleChrome/modern-web-guidance-src>, tag `v1.0.0`, commit `544c250575f7811d87fef8b1c064bc9571cbfb80`, which the registry records as the commit the package was built from. <https://github.com/GoogleChrome/modern-web-guidance>, tag `v1.0.0`, commit `4dd968349e54ca45a05dd5c818fb035c9054b022`, is where the publisher distributes the guides and its skill file; that tree does not hold the index, the search module or the scanner that the launcher loads. Neither was built here: the pin is of the registry's tarball.

Moving to a later version of the package means reading its two modules again, replacing the pin and the lock file together, and running the tests against it. Version 1.0.5 was the latest on 28 December 2026; nothing later than 1.0.0 has been read.

## Licence

The launcher and its tests are first-party, `AGPL-3.0-only`. The package is Apache-2.0 and carries its own `LICENSE` and `THIRD_PARTY_NOTICES`, which arrive with it in `node_modules/modern-web-guidance/`; an image that holds the package holds those files and must keep them. See [NOTICE](NOTICE).
