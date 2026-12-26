# Optional Workhorse tools

After bundling and before hashing the release, run the following with the desired option names. Omit the step for the standard image.

```sh
bash deploy/workhorse/options/append.sh "$release/context/Dockerfile" cuda nsight xvfb android cargo-deny
```

* `cuda` installs the Debian 12 amd64 CUDA 13.4 build toolkit, cuRAND development files and Compute Sanitizer. The image uses Debian g++ for nvcc because the bundled Nix compiler may be newer than CUDA supports. The build compiles and links an sm_86 kernel without a GPU.
* `nsight` adds Nsight Systems and requires `cuda`.
* `xvfb` adds Xvfb, xvfb-run and xauth.
* `android` adds adb, JDK 17, NDK r27d for Linux amd64 and cargo-ndk. Supply the Rust target libraries for the desired ABI separately.
* `cargo-deny` adds Cargo dependency policy checks.

Build with network access to the selected upstream package repositories and review NVIDIA and Android distribution terms before sharing images. These options grant no GPU, profiling or USB permissions. Run hardware checks after deployment on an authorized node.
