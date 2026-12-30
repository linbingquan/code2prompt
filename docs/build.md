# Build and development

Built and tested with stable Rust 1.101.0 (edition 2024); no nightly features and no external crates.

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl  # static binary, low RSS (Linux)
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

On macOS and Windows, use `cargo build --release`. On Linux, static musl linking avoids the glibc dynamic runtime (~1.7 MiB baseline RSS) and keeps the binary self-contained with minimal memory overhead. Release profile uses `opt-level = "z"`, thin LTO, `panic = "abort"` and symbol stripping to keep the binary small.

CI workflows are in `.github/workflows/ci.yml` (tests, formatting, clippy) and `.github/workflows/release.yml` (release artifacts).
