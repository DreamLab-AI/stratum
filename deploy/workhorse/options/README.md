# Optional Workhorse tools

After bundling and before hashing the release, run the following with the desired option names. Omit the step for the standard image.

```sh
bash deploy/workhorse/options/append.sh "$release/context/Dockerfile" cuda nsight xvfb android cargo-deny musl build-tools
```

* `cuda` installs the Debian 12 amd64 CUDA 13.4 build toolkit, cuRAND development files and Compute Sanitizer. The image uses Debian g++ for nvcc because the bundled Nix compiler may be newer than CUDA supports. The build compiles and links an sm_86 kernel without a GPU.
* `nsight` adds Nsight Systems and requires `cuda`.
* `xvfb` adds Xvfb, xvfb-run and xauth.
* `android` adds adb, JDK 17, NDK r27d for Linux amd64 and cargo-ndk. Supply the Rust target libraries for the desired ABI separately.
* `cargo-deny` adds Cargo dependency policy checks.
* `musl` adds Debian's musl C compiler as `x86_64-linux-musl-gcc`, the name Cargo's C builds look for, so crates with C parts such as `ring` build for `x86_64-unknown-linux-musl`. It has no C++ compiler.
* `build-tools` adds the linkers mold and lld, Ninja, gdb, valgrind, perf, btop and cargo-nextest. Nothing uses them by default. sccache is left out on purpose: on 31 December 2026 a filled cache took a clean release build of two of this repository's crates from 51 to 47 seconds, and made a clean build of three crates' tests slower, 39 seconds against 36. The host's kernel settings decide whether perf and gdb may observe a process.

Build with network access to the selected upstream package repositories and review NVIDIA and Android distribution terms before sharing images. These options grant no GPU, profiling or USB permissions. Run hardware checks after deployment on an authorized node.

Debian packages come from the image's own dated snapshot. NVIDIA has no such snapshot: the four packages named here are pinned to a version, but what they depend on is the newest of the 13.4 line in NVIDIA's index on the day of the build. So two builds of one revision can differ there, an exception to D01. The Android archive, cargo-ndk, cargo-deny and cargo-nextest are pinned. Naming an option twice in separate runs is refused.
