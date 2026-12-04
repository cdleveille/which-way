# rust-init

A minimal template for starting a new Rust project.

## Prerequisites

- **rustup**: installs and manages the Rust toolchain. Install it from [rustup.rs](https://rustup.rs). It also installs `rustc` (the compiler) and `cargo` (the build tool and package manager).
- **A C linker**: `gcc` or `clang`. On Arch/CachyOS, install `base-devel`. On Debian/Ubuntu, install `build-essential`.
- **VS Code extensions** (optional): [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer) for completions and inline errors, and [CodeLLDB](https://marketplace.visualstudio.com/items?itemName=vadimcn.vscode-lldb) for debugging.

`rust-toolchain.toml` pins the stable channel and installs `rustfmt` and `clippy` automatically the first time you run a cargo command in this folder.

## Commands

| Command | Purpose |
|---|---|
| `cargo run` | Build and run the program. |
| `cargo build` | Debug build (fast to compile, slow to run). |
| `cargo build --release` | Optimized build. |
| `cargo check` | Type-check only. Much faster than a full build. |
| `cargo clippy` | Linter. It suggests more idiomatic Rust. |
| `cargo fmt` | Auto-format the code. |
| `cargo fmt --check` | Check formatting without changing files. |
| `cargo test` | Run tests. |
| `cargo add <crate>` | Add a dependency (for example `cargo add serde`). |
| `cargo update` | Update dependencies within the versions `Cargo.toml` allows. |
| `cargo doc --open` | Build and open documentation for your code and dependencies. |
| `cargo clean` | Delete build output. |
