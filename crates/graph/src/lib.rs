use serde::Serialize;

mod query;
pub use query::*;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Class,
    Method,
    Function,
    Service,
    Event,
    File,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Identity {
    pub kind: Kind,
    pub name: String,
}

impl Identity {
    pub fn new(kind: Kind, name: impl Into<String>) -> Self {
        let name = name.into();
        let name = if matches!(kind, Kind::Class | Kind::Method | Kind::Function) {
            name.trim_start_matches('\\').to_owned()
        } else {
            name
        };
        Self { kind, name }
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Locator {
    Php { path: String, start: u32, end: u32 },
    Console { command: String, path: String },
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Declaration {
    pub identity: Identity,
    pub locator: Option<Locator>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Producer {
    Php,
    Container,
    EventDispatcher,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    Aliases,
    Calls,
    Dispatches,
    Extends,
    Implements,
    Injects,
    InstanceOf,
    ListenedBy,
    References,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    Resolved,
    Possible,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Declared,
    Candidate,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Target {
    pub identity: Identity,
    pub resolution: Resolution,
    pub role: Option<Role>,
}

#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Details {
    pub priority: Option<i64>,
    pub position: Option<usize>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Occurrence {
    pub relation: Relation,
    pub targets: Vec<Target>,
    pub source: Identity,
    pub locator: Locator,
    pub producer: Producer,
    pub details: Details,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Gap {
    pub reason: &'static str,
    pub locator: Option<Locator>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Coverage {
    pub producer: Producer,
    pub roots: Vec<String>,
    pub counts: std::collections::BTreeMap<String, usize>,
    pub gaps: Vec<Gap>,
}

#[derive(Default)]
pub struct Evidence {
    pub declarations: Vec<Declaration>,
    pub occurrences: Vec<Occurrence>,
    pub coverage: Vec<Coverage>,
}

#[derive(Debug)]
pub struct SourceFailure {
    pub producer: Producer,
    pub reason: &'static str,
}
