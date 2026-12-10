# AppImage parser fuzzing

The `appimage_inspect` target never executes an AppImage. It writes each
candidate to a disposable directory and passes it to `oxilift_core::appimage::inspect`.

Inputs beginning with the ELF magic are parsed unchanged. Other inputs use the
first byte modulo four as an operation over the remaining bytes:

1. parse the remaining bytes directly;
2. XOR byte positions in the built-in Type 2 fixture;
3. truncate the fixture;
4. append bytes to the fixture.

The checked `base-image` corpus entry selects the unmodified fixture, including
its ELF runtime, SquashFS payload, desktop entry, icon, AppStream metadata,
update information and signature sections.

Run the target with a nightly toolchain:

```sh
cargo +nightly fuzz run appimage_inspect -- -max_len=65536
```

LeakSanitizer may need to be disabled under a ptrace-based runner:

```sh
ASAN_OPTIONS=detect_leaks=0 cargo +nightly fuzz run appimage_inspect
```
