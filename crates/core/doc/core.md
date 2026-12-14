# rust-view-core

Static metrics for a cargo workspace, exported as JSON for an external visualization tool.
The output format is specified by `spec/report.schema.json`; `spec/example.json` shows it.

## Decided

### Boundary

- Core is pure: no filesystem, no process spawning, no manifest parsing.
- `analyze(&[CrateInput]) -> Analysis { report, errors }`.
- The CLI supplies source text, target roots, declared dependencies, and the resolved package
  graph (from `cargo metadata`). Core passes the last two through untouched.
- `analyze` never fails. Bad input is skipped and listed in `errors`
  (`Parse`, `MissingModule`, `Orphan`); errors are not part of the JSON.
- Each error is listed once, though a file shared by two targets is walked for each. A file that
  does not parse is a `Parse` error only: its `mod` is not missing, and what it would declare
  is unknown, so no file under its module directory is an `Orphan`.

### Report

- Shape: `report -> crates[] -> files[]`, with `totals` on the report and on each crate.
- Per file: `root`, `lines`, `tests`, `items`, `functional`, `suppressions`, `error_handling`,
  `definitions`, `imports`, `reexports`, `flows`.
- `root` names the file's target. Module paths repeat across a crate's targets (each has its own
  `crate`), so consumers key modules by root and module.
- Per crate: `version`, `dependencies` (declared: name, req, kind, source), and `packages`
  (resolved: the crate plus everything it transitively depends on, each with name, version,
  source, and edges by name, version, and kind).
- A package also carries what its manifest says of it, as written: `description`, `license`,
  `authors`, `keywords`, `categories`, `repository`, `homepage`, `documentation`, and `features`
  (every declared feature, and whether the resolved graph enables it).
- Each report carries its crate's whole closure, so one report draws a full graph; consumers
  merge packages across reports by name and version.
- Counts, plus names where a consumer needs them to connect things (`definitions`, `imports`,
  `reexports`, `flows`). No line locations.
- A flow is one fn, conversion impl, or channel end a field holds, with the types it takes and
  gives. Consumers draw fns as nodes between types and slice the graph; the rules below stay
  in core.
- Totals sum the per-file counts, plus a `files` count. Definitions, imports, re-exports,
  and flows are not totalled.
- Unknown keys are rejected; any shape change bumps `version`.
- Dropped: test coverage, dead item count.

### Rules

- **Test code** is a `#[cfg(test)]` item, associated item, field, or variant, test fns, files
  under `tests/`, and files reached through a test-only `mod`. Everything except `lines.test`
  and `tests` excludes it. `#[cfg(test)]` elsewhere (a statement, a parameter) is not read.
- **Test fn**: any attribute whose last path segment is `test` (covers `#[tokio::test]`).
- **`cfg`**: `cfg(all(test, ..))` is test code, `cfg(not(test))` is not. Other `cfg` gates are
  ignored; all code is counted.
- **Lines**: code if a token touches the line, else blank if empty, else doc if a doc comment
  touches it, else comment. `#[doc = ..]` attributes are doc comments; `#[doc(..)]` is code.
  Doc lines inside test code stay doc.
- **Definitions**: each named item with its kind, defining module (inline modules included), and
  whether it has a visibility modifier (`pub(crate)` counts; a macro needs `#[macro_export]`).
  Left out: `mod`s (the module paths carry them), `impl` blocks, methods, `const _`, and items
  local to a fn body.
- **Imports**: one edge per target module, keyed by file. `use` declarations plus qualified
  `crate`/`self`/`super` paths. Same-file targets are omitted. Re-exports are not followed.
- **Unprefixed `use` paths** resolve when the current module defines the first segment: as any
  item if it is the whole path (`pub(crate) use my_macro;`), else as one a path can start with
  (a module, type, or trait; not a fn, const, static, or macro). A leading `::` names an
  outside crate.
- **Fn bodies** keep their names to themselves: an item or `use` in one (or in any block) is no
  part of its module's scope. Its `use` still counts as an import; its `pub use` re-exports
  nothing.
- **Re-exports**: each `pub use` name is traced hop by hop to its definition, ending in
  `definition`, `external`, or `unresolved`. `pub(crate) use` counts. A re-exported module is
  named in its parent, the crate root (`pub use crate as root`) as `self` in `crate`.
- **Macro bodies**: a call in item position is parsed as items. Failing that, as an expression
  list; failing that, its brace groups that hold items are visited and each name after an item
  keyword is recorded as a definition. Any other call is parsed as an expression list or skipped.
- **Combinators** are matched by method name.
- **Flows**: each fn and method outside fn bodies whose signature names a type is one flow:
  its parameters' types are `inputs`, its return's `outputs`. Each is marked by how it is taken
  or given, set by the nearest reference around it: `move`, `read` (`&`), `mut` (`&mut`). A
  `&mut` input is changed in place, so consumers walk it both ways. A trait's own methods give
  none; its impls do.
- **Flow types**: a struct, enum, or union of the crate, or an outside type named through a
  `use` or a qualified path, kept as written (`std::io::Error`). A bare name nothing brings
  into scope (primitive, prelude type, type parameter) is no type. A glob import brings in
  types and the modules a path starts with (`sub::Foo`). Aliases are expanded where they are
  defined, 8 deep; a parameter given no argument takes its default, read there too.
- **Wrappers** stand for the types inside them: `Result`, `Option`, `Vec`, `Box`, `Rc`, `Arc`,
  `Pin`, `Poll`, references, pointers, slices, arrays, tuples. A `Result`'s second type is
  flagged `error`. Matched by name, unless the crate defines a type of that name.
- **Conversions**: `impl From<A> for B`, `TryFrom`, and `Into` are flows of kind `convert`
  from `A` to `B`, with `TryFrom`'s `Error` as an error, kept if both ends name a type. The
  methods of those impls give nothing more. Consumers draw one as an edge between its types.
- **Channels**: `Receiver<T>` stands for `T`. `Sender<T>` as a parameter makes `T` an output;
  given back, it gives nothing. A field holding a sender is a flow of kind `field` from its
  type (`read`) to `T`, one holding a receiver from `T` to its type; no other field gives a
  flow. Each channel end a field holds is one flow, whatever types `T` names. All are flagged
  `channel` and taken by `move`, so the two sides of a channel meet at `T`.

## Worth knowing

- **Macro-generated names are invisible.** Items written inside a call are seen; names a macro
  builds from its arguments or a derive generates are not, and re-exports of them end as
  `unresolved` (81 of 123 in http).
- **Scraped names are fuzzy.** They serve name resolution only, are neither counted as items nor
  listed in `definitions`, and can be wrong
  (a method in an `impl`-like macro, `N` in `<const N: usize>`). A scraped `mod` is not followed.
  Their kind is not kept, so any of them can start a path.
- **Paths do not pass through a re-exported module.** With `pub use b::sub;` in `a`,
  `a::sub::Foo` names no type, and `sub::Foo` after `use a::*;` reads as an outside one.
- **A leading `::` is read as edition 2018 on.** In 2015 it can name a module of the crate root.
- **Foreign items are not definitions.** `fn`s and `static`s in `extern` blocks are not
  recorded; re-exports of them end as `unresolved` (most of libc's 222).
- **Combinator matching is fuzzy.** `take` and `last` are left out to avoid `Option::take` and
  slice `last`; false positives such as `str::find` remain.
- **Flows are signatures only.** What a body does is not read: a channel made and used inside
  one fn, a struct literal, an inferred type. `impl Trait`, `dyn Trait`, closures, fn pointers,
  and associated types (`Self::Item`) name no type.
- **A flow does not say which input reaches which output.** Every input of a fn is taken to
  reach every output.
- **Flow names are not unique.** Two impls can give a type the same method (`PartialEq<A>` and
  `PartialEq<B>`), and `cfg` can keep two fns of one name; consumers merge them.
- **Outside types are not wrappers unless listed.** `Mutex<T>`, `HashMap<K, V>`, and the like
  are nodes of their own and hide their arguments. A workspace sibling's type is an outside
  type, named by the path used to reach it, so one type can appear under two paths.
- **Shared outside types are hubs.** `std::task::Context` and `std::fmt::Formatter` are taken
  by `&mut` in many signatures; consumers should not walk on through outside types.
- **Orphans are common.** Fixture files (e.g. trybuild's `tests/ui/*.rs`) are reported as
  `Orphan`; the CLI should treat them as warnings.
- **`public` is the modifier, not reachability.** A `pub` item in a private module is `public`.
- **Re-exports in inline modules lose their scope.** They are listed under the file with no
  record of the inline module they are exported from.
- **A binary importing its own library** (`use my_pkg::x` in `main.rs`) is treated as external.
- **A file shared by two targets** is attributed to the first root that reaches it outside
  test code, else the first that reaches it.
- **A file declared twice in one target** (`#[cfg(test)] mod a; #[cfg(not(test))] mod a;`, or a
  second `mod` with `#[path]`) is test-only only if every declaration that reaches it is. It
  takes its module path from a non-test one, whatever the order; which of two non-test ones is
  left to the walk.
- **Test-only modules are out of reach of non-test code**, inline or not. A path into one
  (`pub use crate::testing::Fixture`, with `testing` behind `cfg(any(test, feature = ".."))`)
  resolves no further than its parent: the import names `testing` there and the re-export ends
  `unresolved`.
- **`packages` is as cargo resolves it**: every platform's dependencies, default features of
  the workspace, and the crate's own dev-dependencies only (a path dependency's are left out).
  It is empty when resolution fails, e.g. offline with a cold cache.
- **A package's enabled features are the workspace's union**: what any member, platform, or
  dependency kind turns on, so one build may enable fewer.
- **Package URLs are unchecked text** from a third party's manifest; consumers link only the
  `http(s)` ones.
- **Packages are keyed by name and version.** The same name and version from two sources
  (a fork depended on directly beside the registry's crate reached transitively; `[patch]`
  leaves only one) is collapsed by the CLI into one entry: the manifest of the first by source
  (path, git, registry) then cargo id, and the edges of all, one per name, version, and kind.
- **syn is 3.x.**
- **`jsonschema` is a heavy dev-dependency**; the library itself depends only on `syn`,
  `proc-macro2`, and `serde`.

## Remaining

- **Spec**: add a `module` field to re-exports to keep inline-module scope.
- **Resolution**: resolve a binary's imports of its own library; record `extern` block items as
  definitions.
- **Flows**: name a workspace sibling's type by its definition, so the graphs of two reports
  join; read a trait's own method signatures.
- **Macro expansion**, if revisited: have the CLI run `cargo rustc -- -Zunpretty=expanded`
  (nightly, needs a successful build, one cfg set) and pass the text into core as data, scanned
  for definitions only. A `macro_rules!` interpreter in core would stay pure but miss dependency
  macros and proc macros.
