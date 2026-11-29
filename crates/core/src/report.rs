//! Report types; the serialized form is specified by `spec/report.schema.json`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::AddAssign;

pub const VERSION: u32 = 8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub version: u32,
    pub totals: Totals,
    pub crates: Vec<Crate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Crate {
    pub name: String,
    pub version: String,
    pub path: String,
    pub totals: Totals,
    pub dependencies: Vec<Dependency>,
    pub packages: Vec<Package>,
    pub files: Vec<File>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dependency {
    pub name: String,
    pub req: Option<String>,
    pub kind: DepKind,
    pub source: DepSource,
}

/// A node of a crate's resolved dependency graph, with what its manifest says of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Package {
    pub name: String,
    pub version: String,
    pub source: DepSource,
    pub description: Option<String>,
    pub license: Option<String>,
    pub authors: Vec<String>,
    pub keywords: Vec<String>,
    pub categories: Vec<String>,
    pub repository: Option<String>,
    pub homepage: Option<String>,
    pub documentation: Option<String>,
    /// Every declared feature, and whether the resolved graph enables it.
    pub features: BTreeMap<String, bool>,
    pub dependencies: Vec<PackageDep>,
}

/// An edge to the package with this name and version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageDep {
    pub name: String,
    pub version: String,
    pub kind: DepKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DepKind {
    Normal,
    Dev,
    Build,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DepSource {
    Registry,
    Path,
    Git,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Totals {
    pub files: u32,
    #[serde(flatten)]
    pub metrics: Metrics,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct File {
    pub path: String,
    pub module: String,
    /// Root file of the target the file belongs to.
    pub root: String,
    #[serde(flatten)]
    pub metrics: Metrics,
    pub definitions: Vec<Definition>,
    pub imports: Vec<Import>,
    pub reexports: Vec<Reexport>,
    pub flows: Vec<Flow>,
    /// The file's text, line by line, with each character replaced by the class of what it is
    /// part of.
    pub shape: Vec<String>,
}

/// A named item other than a `mod`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Definition {
    pub name: String,
    pub kind: ItemKind,
    /// The file's module, extended by any inline modules around the item.
    pub module: String,
    /// Has a visibility modifier; `#[macro_export]` for a macro.
    pub public: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    Struct,
    Enum,
    Union,
    Trait,
    Fn,
    Const,
    Static,
    Type,
    Macro,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Import {
    pub module: String,
    pub file: String,
    pub names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reexport {
    pub name: String,
    pub trace: Vec<Hop>,
    pub end: End,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hop {
    pub module: String,
    pub file: Option<String>,
    pub name: String,
}

/// A fn, a conversion impl, or a field holding a channel end, and the types whose values pass
/// through it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Flow {
    /// The fn (`Type::method` for a method), the conversion trait, or `Type.field`.
    pub name: String,
    /// The file's module, extended by any inline modules around the flow.
    pub module: String,
    pub kind: FlowKind,
    pub inputs: Vec<Port>,
    pub outputs: Vec<Port>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlowKind {
    Fn,
    /// A `From`, `TryFrom`, or `Into` impl.
    Convert,
    Field,
}

/// A type a flow takes or gives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Port {
    #[serde(rename = "type")]
    pub ty: Hop,
    pub by: Mode,
    /// The error of a `Result`.
    pub error: bool,
    /// The values cross a channel.
    pub channel: bool,
}

/// How a port's type is taken or given.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// By value.
    Move,
    /// By `&`.
    Read,
    /// By `&mut`: the fn changes it in place.
    Mut,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum End {
    Definition,
    External,
    Unresolved,
}

/// Declares structs of summable fields.
macro_rules! summable {
    ($($name:ident: $ty:ty { $($field:ident),* $(,)? })*) => {$(
        #[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
        pub struct $name {
            $(pub $field: $ty,)*
        }

        impl AddAssign for $name {
            fn add_assign(&mut self, other: Self) {
                $(self.$field += other.$field;)*
            }
        }
    )*};
}

summable! {
    Lines: u32 { code, test, doc, comment, blank }
    Tests: u32 { count, ignored }
    Items: u32 {
        r#struct, r#enum, union, r#trait, r#impl, r#fn, method,
        r#const, r#static, r#type, r#mod, r#macro,
    }
    Functional: u32 { closures, combinators, higher_order_fns }
    Suppressions: u32 { todo, unimplemented, unreachable, allow }
    ErrorHandling: u32 { unwrap, expect, panic, propagate }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Metrics {
    pub lines: Lines,
    pub tests: Tests,
    pub items: Items,
    pub functional: Functional,
    pub suppressions: Suppressions,
    pub error_handling: ErrorHandling,
}

impl AddAssign for Metrics {
    fn add_assign(&mut self, other: Self) {
        self.lines += other.lines;
        self.tests += other.tests;
        self.items += other.items;
        self.functional += other.functional;
        self.suppressions += other.suppressions;
        self.error_handling += other.error_handling;
    }
}

impl AddAssign for Totals {
    fn add_assign(&mut self, other: Self) {
        self.files += other.files;
        self.metrics += other.metrics;
    }
}
