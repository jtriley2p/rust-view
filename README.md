# rust-view

cargo project metrics & visualization dashboard.

features:

- a metrics overview of the codebase
- a module tree & export/re-export display
- a type flow graph (shows how functions transform types)
- an external dependency graph

## showcase

### overview page

![Overview Page screenshot](./assets/overview.webp)

### module items page

![Module Items Page screenshot](./assets/module-items.webp)

### type flow page

![Type Flow Page screenshot](./assets/type-flow.webp)

### external dependencies page

![External Dependencies Page screenshot](./assets/ext-deps.webp)

## setup

requires:

- [rust](https://rustup.rs) (1.88+)
- [bun](https://bun.sh)

run:

```sh
# FIRST: dashboard (cli embeds it)
(cd web && bun install && bun run build)

# SECOND: `rust-view` cli in `~/.cargo/bin`
cargo install --path crates/cli --locked
```

- `~/.cargo/bin` must be in `PATH` (rustup sets this up).

## usage

```sh
# gen report & open dashboard
rust-view . --open

# only gen reports
rust-view .

# only open dashboard
rust-view --open

# report on a remote project over ssh
rust-view user@vps:/path/to/project --open
rust-view ssh://user@vps:2222/~/project --open
```

reports go in `~/.rust-view` (override with `$RUST_VIEW_HOME`). remote targets use the system `ssh` binary (override with `$SSH`) and only require `cargo` on the remote host.
