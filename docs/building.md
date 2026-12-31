# Building SynckHub PDF

## macOS

Use the Rust toolchain pinned in `rust-toolchain.toml` and select Xcode with
`xcode-select`. From the repository root:

```sh
cargo run --locked -p pdf-reader
script/shared bundle-macos
open "target/bundle/SynckHub PDF.app"
```

The script builds one release executable for the Rust host architecture and
ad-hoc signs the app for local use. `script/shared install-macos` puts it in Applications.
To regenerate the macOS and Windows icons from the CC0 SVG, run
`apps/pdf/render-icons-macos`.
[How a version is made](https://github.com/synckhub/shared/blob/main/docs/releasing.md) is for the installers.

`apps/pdf/app.json` tells the shared scripts what they need to know of SynckHub PDF: its names, its
identifier, where its releases are and the licences that Cargo does not know of.
`Info.plist` and `setup.iss` say what it opens on a Mac and on Windows.

## The shared code

What this app has in common with our other apps is in [synckhub/shared](https://github.com/synckhub/shared): the
frontend, the assistant, dictation, and the scripts that make and release an app. The `Cargo.toml` of the
workspace names one commit of it, and Cargo downloads that.

`script/shared` runs a script of that same commit, such as `script/shared install-macos`.

To change something in it, have both repositories in one folder:

```sh
cargo run --config ../shared/.cargo/local.toml
script/shared --local install-macos
```

This builds with `../shared` as it is now, and leaves the shared code out of `Cargo.lock` meanwhile. When the
change is pushed, `../shared/script/pin` makes this app name the last commit of `../shared`, and puts that right. Do it in Folio and in SynckHub PDF, on the same day. A change of
something in `vendor` of `shared` is not seen until then.

## Windows cross-build from macOS

Use `cargo-xwin`, LLVM with `clang-cl`, and the `x86_64-pc-windows-msvc` Rust
target. The workspace check passed with Rust 1.100.0 and cargo-xwin 0.23.1 on
Apple Silicon:

```sh
cargo xwin check --locked --target x86_64-pc-windows-msvc --workspace
```

The standard release build stops in `gpui_renderer_d3d11` 0.3.0:

```sh
cargo xwin build --locked --release --target x86_64-pc-windows-msvc -p pdf-reader --bin pdf-reader
```

GPUI compiles its shaders with `fxc.exe`, which only runs on Windows. Build the
release on Windows with a Windows SDK, or set `GPUI_SHADERS_DIR` to a directory
with the `.cso` files from a Windows build of the same GPUI version. GPUI also
publishes compiled shader archives in its [releases][gpui-releases]; no archive
has been matched to 0.3.0 yet.

For a link check from the Mac, with `llvm-rc` from LLVM and placeholder shaders:

```sh
cargo xwin rustc --locked --release --target x86_64-pc-windows-msvc -p pdf-reader --bin pdf-reader \
  --config 'profile.release.package.gpui_renderer_d3d11.debug-assertions=true'
```

The result cannot draw a window.

[gpui-releases]: https://github.com/zed-industries/gpui/releases
