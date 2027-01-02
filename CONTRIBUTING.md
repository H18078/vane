# Contributing

vane is early; the C API is a draft until 1.0 and changes as needed.

## Public specifications only

Like crate, vane is written from public specifications (see
[docs/PROVENANCE.md](docs/PROVENANCE.md)):

- Don't copy code from other emulators (QEMU, iSH, FEX, Box64, UTM, crate or
  any other) and don't read their source while working on vane.
- Reading crate's documentation for measurements and design ideas is fine;
  cite it.
- A guest program's source (musl, busybox) may be read to learn what the Linux
  ABI is expected to do. Never copy it into vane.

## Before a pull request

    cargo fmt --all
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test
    tests/guests/run.sh

Commit messages start with the part they change, as in `vane-jit: ...` or
`docs: ...`.

Contributions are under the [MPL-2.0](LICENSE), and each new file begins with
its header.
