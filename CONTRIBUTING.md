# Contributing

## Set up

1. Install [Rust](https://rustup.rs) and the *Desktop development with C++* tools
   of Visual Studio Build Tools.
2. `cargo install tauri-cli --version "^2" --locked`
3. `cargo run -p uproot` starts a development version. It has no administrator
   rights, so it finds less than a release.

`cargo run --example inspect -- "name"` prints what Uproot would offer to remove
for a program. It only reads.

`scripts/sandbox` tries Uproot on well-known programs inside Windows Sandbox and
reports what it missed and whether it deleted too much.

## Where things are

| Folder | Contents |
| --- | --- |
| `crates/uproot-core` | The engine: inventory, scan, safety, removal, backup |
| `app` | The Tauri program around it |
| `ui` | The interface: plain HTML, CSS and JavaScript, no build step |

## Before a pull request

```
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

- Changes to `safety.rs` need a test that shows what is refused and what is allowed.
- A new kind of leftover is *Certain* only if it points to the program's own
  folder. A matching name alone is never more than *Very likely*.
- Texts are in `ui/i18n.js`. To add a language, copy `en` and translate it.
