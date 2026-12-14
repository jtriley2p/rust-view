//! Module tree: which file defines which module.

use crate::scan::Scan;
use crate::{CrateInput, Error};
use std::collections::{HashMap, HashSet};

/// Where a file sits in its crate.
#[derive(Debug)]
pub struct Place {
    /// Index into `CrateInput::roots` of the target the file belongs to.
    pub root: usize,
    /// Module path, e.g. `crate::a::b`.
    pub module: String,
    /// Under `tests/`, or reached only through test-only `mod`s.
    pub test: bool,
}

#[derive(Debug, Default)]
pub struct Tree {
    pub files: HashMap<String, Place>,
    /// (root, module path) -> defining file, inline modules included, test-only ones left out.
    pub modules: HashMap<(usize, String), String>,
}

pub fn build(krate: &CrateInput, scans: &HashMap<&str, Scan>, errors: &mut Vec<Error>) -> Tree {
    let mut tree = Tree::default();
    let tests_dir = join(&[&krate.path, "tests"]) + "/";
    let given: HashSet<&str> = krate.files.iter().map(|f| f.path.as_str()).collect();
    // Where the modules of files that were not parsed would sit.
    let mut unknown = Vec::new();
    for (root, path) in krate.roots.iter().enumerate() {
        // (file, module, whether child modules sit beside the file, test)
        let mut stack = vec![(path.clone(), "crate".to_string(), true, false)];
        // Test-only declarations wait, so a file a non-test one also reaches is not test-only.
        let mut deferred = Vec::new();
        let mut seen = HashSet::new();
        while let Some((path, module, owns_dir, test)) = stack.pop().or_else(|| deferred.pop()) {
            if !seen.insert(path.clone()) {
                continue;
            }
            let test = test || path.starts_with(&tests_dir);
            let (dir, file) = path.rsplit_once('/').unwrap_or(("", &path));
            let base = match owns_dir {
                true => dir.to_string(),
                false => join(&[dir, file.strip_suffix(".rs").unwrap_or(file)]),
            };
            let Some(scan) = scans.get(path.as_str()) else {
                unknown.push(if base.is_empty() { base } else { base + "/" });
                continue;
            };
            for m in &scan.mods {
                let child = format!("{}::{}", scoped(&module, &m.scope), m.name);
                if m.inline {
                    if !(test || m.test) {
                        tree.modules.insert((root, child), path.clone());
                    }
                    continue;
                }
                let inner = join(&[&base, &m.scope.join("/")]);
                let candidates = match &m.path {
                    Some(p) if m.scope.is_empty() => vec![(join(&[dir, p]), true)],
                    Some(p) => vec![(join(&[&inner, p]), true)],
                    None => vec![
                        (join(&[&inner, &format!("{}.rs", m.name)]), false),
                        (join(&[&inner, &m.name, "mod.rs"]), true),
                    ],
                };
                // A given file that did not parse still stands for its module.
                match candidates
                    .into_iter()
                    .find(|(p, _)| given.contains(p.as_str()))
                {
                    Some((file, owns_dir)) => {
                        let test = test || m.test;
                        let stack = if test { &mut deferred } else { &mut stack };
                        stack.push((file, child, owns_dir, test));
                    }
                    None => {
                        let missing = Error::MissingModule {
                            path: path.clone(),
                            module: child,
                        };
                        // A file shared by two targets is walked once for each.
                        if !errors.contains(&missing) {
                            errors.push(missing);
                        }
                    }
                }
            }
            if !test {
                tree.modules.insert((root, module.clone()), path.clone());
            }
            // The first root to reach a file has it, unless only a later one does outside tests.
            if tree.files.get(&path).is_none_or(|p| p.test && !test) {
                tree.files.insert(path, Place { root, module, test });
            }
        }
    }
    for f in &krate.files {
        let parsed = scans.contains_key(f.path.as_str());
        let unknown = unknown.iter().any(|dir| f.path.starts_with(dir));
        if parsed && !unknown && !tree.files.contains_key(&f.path) {
            errors.push(Error::Orphan {
                path: f.path.clone(),
            });
        }
    }
    tree
}

/// `module` extended by the inline modules in `scope`.
pub fn scoped(module: &str, scope: &[String]) -> String {
    scope.iter().fold(module.to_string(), |m, s| m + "::" + s)
}

/// Joins `/`-separated paths, resolving `.` and `..`.
fn join(parts: &[&str]) -> String {
    let mut out = Vec::new();
    for seg in parts.iter().flat_map(|p| p.split('/')) {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            seg => out.push(seg),
        }
    }
    out.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source;

    fn tree(path: &str, roots: &[&str], files: &[(&str, &str)]) -> (Tree, Vec<Error>) {
        let krate = CrateInput {
            name: "k".into(),
            version: "0.1.0".into(),
            path: path.into(),
            dependencies: vec![],
            packages: vec![],
            roots: roots.iter().map(|r| r.to_string()).collect(),
            files: files
                .iter()
                .map(|(p, t)| Source {
                    path: p.to_string(),
                    text: t.to_string(),
                })
                .collect(),
        };
        let scans = files
            .iter()
            .filter_map(|(p, t)| Some((*p, crate::scan::scan(t).ok()?)))
            .collect();
        let mut errors = vec![];
        (build(&krate, &scans, &mut errors), errors)
    }

    #[test]
    fn layouts() {
        let (t, errors) = tree(
            "k",
            &["k/src/lib.rs", "k/tests/it.rs"],
            &[
                (
                    "k/src/lib.rs",
                    "mod a; mod b; mod inline { mod c; } #[path = \"other/p.rs\"] mod p; #[cfg(test)] mod t; mod gone;",
                ),
                ("k/src/a.rs", "mod x;"),
                ("k/src/a/x.rs", ""),
                ("k/src/b/mod.rs", "mod y;"),
                ("k/src/b/y.rs", ""),
                ("k/src/inline/c.rs", ""),
                ("k/src/other/p.rs", "mod q;"),
                ("k/src/other/q.rs", ""),
                ("k/src/t.rs", "mod deep;"),
                ("k/src/t/deep.rs", ""),
                ("k/tests/it.rs", "mod common;"),
                ("k/tests/common/mod.rs", ""),
                ("k/src/stray.rs", ""),
            ],
        );
        let module = |p: &str| (t.files[p].root, t.files[p].module.as_str(), t.files[p].test);
        assert_eq!(module("k/src/lib.rs"), (0, "crate", false));
        assert_eq!(module("k/src/a/x.rs"), (0, "crate::a::x", false));
        assert_eq!(module("k/src/b/y.rs"), (0, "crate::b::y", false));
        assert_eq!(module("k/src/inline/c.rs"), (0, "crate::inline::c", false));
        assert_eq!(module("k/src/other/q.rs"), (0, "crate::p::q", false));
        assert_eq!(module("k/src/t/deep.rs"), (0, "crate::t::deep", true));
        assert_eq!(module("k/tests/it.rs"), (1, "crate", true));
        assert_eq!(module("k/tests/common/mod.rs"), (1, "crate::common", true));
        assert_eq!(t.modules[&(0, "crate::inline".to_string())], "k/src/lib.rs");
        assert_eq!(
            errors,
            [
                Error::MissingModule {
                    path: "k/src/lib.rs".into(),
                    module: "crate::gone".into()
                },
                Error::Orphan {
                    path: "k/src/stray.rs".into()
                },
            ]
        );
    }

    #[test]
    fn root_package() {
        let (t, errors) = tree(
            ".",
            &["src/main.rs", "tests/t.rs"],
            &[("src/main.rs", ""), ("tests/t.rs", "")],
        );
        assert!(!t.files["src/main.rs"].test && t.files["tests/t.rs"].test);
        assert_eq!(errors, []);
    }

    #[test]
    fn unparsed_file_is_not_missing() {
        let files = [
            ("src/lib.rs", "mod bad; mod good; mod gone;"),
            ("src/bad.rs", "fn ("),
            ("src/bad/child.rs", ""),
            ("src/good.rs", ""),
            ("src/stray.rs", ""),
        ];
        let (t, errors) = tree(".", &["src/lib.rs"], &files);
        assert!(t.files.contains_key("src/good.rs") && !t.files.contains_key("src/bad.rs"));
        // The parse error is `analyze`'s to report; what `bad` would declare is unknown.
        assert_eq!(
            errors,
            [
                Error::MissingModule {
                    path: "src/lib.rs".into(),
                    module: "crate::gone".into()
                },
                Error::Orphan {
                    path: "src/stray.rs".into()
                },
            ]
        );
        // An unparsed root hides everything beside it.
        let (_, errors) = tree(
            ".",
            &["src/lib.rs"],
            &[("src/lib.rs", "fn ("), ("src/a.rs", ""), ("tests/t.rs", "")],
        );
        assert_eq!(
            errors,
            [Error::Orphan {
                path: "tests/t.rs".into()
            }]
        );
    }

    #[test]
    fn non_test_declaration_wins() {
        let place = |files: &[(&str, &str)], roots: &[&str], path: &str| {
            let (t, errors) = tree(".", roots, files);
            assert_eq!(errors, []);
            let p = &t.files[path];
            let listed = t.modules.get(&(p.root, p.module.clone())).cloned();
            (p.root, p.module.clone(), p.test, listed)
        };
        let a = (
            0,
            "crate::a".to_string(),
            false,
            Some("src/a.rs".to_string()),
        );
        for lib in [
            "#[cfg(not(test))] mod a; #[cfg(test)] mod a;",
            "#[cfg(test)] mod a; #[cfg(not(test))] mod a;",
        ] {
            let files = [("src/lib.rs", lib), ("src/a.rs", "")];
            assert_eq!(place(&files, &["src/lib.rs"], "src/a.rs"), a);
        }
        // Reached through a test-only module too, whichever is declared first.
        for lib in ["mod a; #[cfg(test)] mod t;", "#[cfg(test)] mod t; mod a;"] {
            let files = [
                ("src/lib.rs", lib),
                ("src/t.rs", "#[path = \"a.rs\"] mod a;"),
                ("src/a.rs", ""),
            ];
            assert_eq!(place(&files, &["src/lib.rs"], "src/a.rs"), a);
        }
        // And across targets: a later root's non-test declaration beats an earlier test-only one.
        let files = [
            ("src/lib.rs", "#[cfg(test)] mod a;"),
            ("src/main.rs", "mod a;"),
            ("src/a.rs", ""),
        ];
        let a = (
            1,
            "crate::a".to_string(),
            false,
            Some("src/a.rs".to_string()),
        );
        assert_eq!(place(&files, &["src/lib.rs", "src/main.rs"], "src/a.rs"), a);
    }

    #[test]
    fn test_only_modules_are_unlisted() {
        let (t, errors) = tree(
            ".",
            &["src/lib.rs", "tests/it.rs"],
            &[
                (
                    "src/lib.rs",
                    "#[cfg(test)] mod t; #[cfg(test)] mod inline {} mod a { pub struct X; } #[cfg(test)] mod a;",
                ),
                ("src/t.rs", "mod deep; mod nested {}"),
                ("src/t/deep.rs", ""),
                ("src/a.rs", ""),
                ("tests/it.rs", ""),
            ],
        );
        assert_eq!(errors, []);
        assert!(t.files["src/t.rs"].test && t.files["src/t/deep.rs"].test);
        let mut modules: Vec<_> = t.modules.iter().collect();
        modules.sort();
        // The test-only `a.rs` does not displace the inline `a`.
        assert_eq!(
            modules,
            [
                (&(0, "crate".to_string()), &"src/lib.rs".to_string()),
                (&(0, "crate::a".to_string()), &"src/lib.rs".to_string()),
            ]
        );
    }

    /// Non-test code naming a module the heuristic takes for test-only sees the same thing
    /// whether the module is inline or a file.
    #[test]
    fn test_only_module_named_outside_tests() {
        const GATE: &str = "#[cfg(any(test, feature = \"testing\"))]";
        let run = |files: &[(&str, &str)]| {
            let source = |(path, text): &(&str, &str)| Source {
                path: path.to_string(),
                text: text.to_string(),
            };
            let analysis = crate::analyze(&[CrateInput {
                name: "k".into(),
                version: "0.1.0".into(),
                path: ".".into(),
                dependencies: vec![],
                packages: vec![],
                roots: vec!["src/lib.rs".into()],
                files: files.iter().map(source).collect(),
            }]);
            assert_eq!(analysis.errors, []);
            let files = &analysis.report.crates[0].files;
            let seen = |i: usize| (files[i].imports.clone(), files[i].reexports.clone());
            (seen(0), seen(1))
        };
        let user = ("src/user.rs", "pub use crate::testing::Fixture;");
        let lib = |testing: &str| {
            format!("mod user; {GATE} pub mod testing{testing} pub use crate::testing::Fixture;")
        };
        let inline = run(&[("src/lib.rs", &lib(" { pub struct Fixture; }")), user]);
        let file = run(&[
            ("src/lib.rs", &lib(";")),
            user,
            ("src/testing.rs", "pub struct Fixture;"),
        ]);
        assert_eq!(inline, file);
        let ((imports, reexports), (user_imports, _)) = file;
        assert_eq!(imports, []);
        assert_eq!(reexports[0].end, crate::report::End::Unresolved);
        assert_eq!(reexports[0].trace[0].module, "crate");
        assert_eq!(reexports[0].trace[0].name, "testing::Fixture");
        assert_eq!(user_imports[0].file, "src/lib.rs");
        assert_eq!(user_imports[0].names, ["testing"]);
    }

    #[test]
    fn shared_file_errors_once() {
        let files = [
            ("tests/x.rs", "mod common;"),
            ("tests/y.rs", "mod common;"),
            ("tests/common/mod.rs", "mod gone;"),
        ];
        let gone = [Error::MissingModule {
            path: "tests/common/mod.rs".into(),
            module: "crate::common::gone".into(),
        }];
        let (_, errors) = tree(".", &["tests/x.rs", "tests/y.rs"], &files);
        assert_eq!(errors, gone);
        // The same root given twice.
        let (_, errors) = tree(".", &["tests/x.rs", "tests/x.rs"], &[files[0], files[2]]);
        assert_eq!(errors, gone);
    }

    #[test]
    fn parse_error_stands_alone() {
        let source = |path: &str, text: &str| Source {
            path: path.into(),
            text: text.into(),
        };
        let analysis = crate::analyze(&[CrateInput {
            name: "k".into(),
            version: "0.1.0".into(),
            path: ".".into(),
            dependencies: vec![],
            packages: vec![],
            roots: vec!["src/lib.rs".into()],
            files: vec![
                source("src/lib.rs", "mod bad; mod good;"),
                source("src/bad.rs", "fn ("),
                source("src/bad/child.rs", ""),
                source("src/good.rs", ""),
            ],
        }]);
        assert!(
            matches!(&analysis.errors[..], [Error::Parse { path, .. }] if path == "src/bad.rs"),
            "{:?}",
            analysis.errors
        );
        let files = &analysis.report.crates[0].files;
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["src/lib.rs", "src/good.rs"]);
    }
}
