# Building Ran from source

Install Git, Make, rustup, Node.js 24 and pnpm 9. The repository pins the Rust toolchain in `rust-toolchain.toml`.

```sh
git clone https://github.com/magier/ran.git
cd ran
pnpm --prefix frontend install --frozen-lockfile
make build
./target/release/ran --version
```

`make build` builds the frontend first, then compiles the release CLI with the bundled armory. Rebuild after changing either the UI or the bundled actions.

For the separate Ranplant binary, see [local development and Linux builds](https://github.com/magier/ran/blob/main/crates/ranplant/README.md#local-development-and-linux-builds).
