# Contributing

On macOS or Linux, use stable Rust, Git and Perl. From the checkout:

```sh
cargo build --locked
cargo test --locked
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
```

Tests use a temporary `$BOCK_HOME` and imitate ssh. You don't need another computer.

Keep each change to one topic. Explain why you need any new dependency. When behaviour changes, update [DESIGN.md](DESIGN.md) with it.

Both computers must speak the same protocol version. If you change the wire format, raise that version in `src/wire.rs` and update the tests.
