use std::borrow::Cow;

use serde::Serialize;

mod analysis;
mod query;
mod route_callers;
mod template_links;
mod template_names;
mod template_uses;
pub use analysis::*;
pub use query::*;
pub use template_links::TemplateUseGroup;
pub use template_names::*;
pub use template_uses::*;

const ENVIRONMENT: &str = "dev";

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Class,
    Method,
    Function,
    /// A PHP property. Only the report of `analyze` names one.
    Property,
    Service,
    Event,
    Message,
    Route,
    File,
    /// A Twig template by its path. Only a query for the uses of a template names one.
    Template,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Identity {
    pub kind: Kind,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispatcher: Option<String>,
}

impl Identity {
    pub fn new(kind: Kind, name: impl Into<String>) -> Self {
        let name = name.into();
        let name = if matches!(kind, Kind::Class | Kind::Method | Kind::Function) {
            name.trim_start_matches('\\').to_owned()
        } else {
            name
        };
        Self {
            kind,
            name,
            dispatcher: None,
        }
    }

    pub fn event(name: impl Into<String>, dispatcher: Option<&str>) -> Self {
        Self {
            dispatcher: dispatcher.map(str::to_owned),
            ..Self::new(Kind::Event, name)
        }
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Locator {
    Php {
        path: String,
        start: u32,
        end: u32,
        line: u32,
    },
    Console {
        command: String,
        path: String,
    },
    Twig {
        path: String,
        line: u32,
    },
    /// A YAML or XML configuration file.
    Config {
        path: String,
        line: u32,
    },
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
    Router,
    Twig,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    Aliases,
    Calls,
    ConfiguredCall,
    CreatedBy,
    Dispatches,
    DispatchesMessage,
    Extends,
    HandledBy,
    Implements,
    Injects,
    InstanceOf,
    ListenedBy,
    References,
    RoutedTo,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub di_supported: bool,
}

/// Evidence for the last stamp of one stock Symfony stamp class.
#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StampEvidence<T> {
    #[default]
    Absent,
    Possible,
    Present(Option<T>),
}

impl<T> StampEvidence<T> {
    fn is_absent(&self) -> bool {
        matches!(self, Self::Absent)
    }
}

#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct DispatchStamps {
    #[serde(skip_serializing_if = "StampEvidence::is_absent")]
    pub transport_names: StampEvidence<Vec<String>>,
    #[serde(skip_serializing_if = "StampEvidence::is_absent")]
    pub received: StampEvidence<String>,
}

impl DispatchStamps {
    fn is_empty(&self) -> bool {
        self.transport_names.is_absent() && self.received.is_absent()
    }
}

/// Sender evidence under stock Messenger middleware and sender-locator behavior.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchSending {
    SkipReceived,
    ConfiguredRoutesPossible,
    OverrideUnknown,
    OverrideCandidates(Vec<SenderCandidate>),
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SenderCandidate {
    pub transport: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configured_service: Option<String>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct DispatchPath {
    #[serde(skip_serializing_if = "DispatchStamps::is_empty")]
    pub stamps: DispatchStamps,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sending: Option<DispatchSending>,
    pub wrapper: Identity,
    pub dispatch: Locator,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispatcher: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Details {
    #[serde(skip_serializing_if = "DispatchStamps::is_empty")]
    pub stamps: DispatchStamps,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sending: Option<DispatchSending>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dispatch_path: Vec<DispatchPath>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub factory_method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub factory_class: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub factory_function: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip)]
    pub configured_class: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callable_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispatcher: Option<String>,
    #[serde(skip)]
    pub separate_dispatcher: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bus: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handler_service: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_transport: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub attribute_fallback: bool,
}

impl Details {
    fn is_empty(&self) -> bool {
        self.stamps.is_empty()
            && self.sending.is_none()
            && self.priority.is_none()
            && self.position.is_none()
            && self.dispatch_path.is_empty()
            && self.factory_method.is_none()
            && self.factory_class.is_none()
            && self.factory_function.is_none()
            && self.method.is_none()
            && self.callable_type.is_none()
            && self.dispatcher.is_none()
            && self.bus.is_none()
            && self.handler_service.is_none()
            && self.from_transport.is_none()
            && self.transport.is_none()
            && !self.attribute_fallback
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Occurrence {
    pub relation: Relation,
    pub targets: Vec<Target>,
    pub source: Identity,
    pub locator: Locator,
    pub producer: Producer,
    pub details: Details,
    /// Explicit positional slots up to a named argument or unpack. None is an unknown slot.
    #[serde(skip)]
    pub call_arguments: Vec<Option<String>>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Gap {
    pub reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locator: Option<Locator>,
    #[serde(skip)]
    pub owner: Option<Identity>,
    #[serde(skip)]
    pub relation: Option<Relation>,
    #[serde(skip)]
    pub target_kind: Option<Kind>,
    /// None means unknown. An empty list means no named incoming target.
    #[serde(skip)]
    pub possible_targets: Option<Vec<Identity>>,
    #[serde(skip)]
    pub bus: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Coverage {
    pub producer: Producer,
    pub roots: Vec<String>,
    pub counts: std::collections::BTreeMap<String, usize>,
    pub gaps: Vec<Gap>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct InheritedMethod {
    pub receiver: Identity,
    pub declaration: Identity,
}

/// Visible container constructor bindings.
#[derive(Debug, Default)]
pub struct ConstructorWiring {
    pub bindings: Vec<ConstructorBinding>,
    pub default_dispatcher: Option<String>,
    pub separate_dispatchers: std::collections::BTreeSet<String>,
    pub messenger_buses: std::collections::BTreeSet<String>,
}

#[derive(Debug)]
pub struct ConstructorBinding {
    pub class: String,
    /// Opaque bindings have no positional evidence.
    pub slots: Option<Vec<ConstructorSlot>>,
}

#[derive(Debug)]
pub enum ConstructorSlot {
    Service(ConstructorTarget),
    Scalar(ScalarKind),
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScalarKind {
    String,
    Integer,
    Float,
    Boolean,
    Null,
}

#[derive(Debug)]
pub struct ConstructorTarget {
    pub id: String,
    pub class: String,
    pub ordinary: bool,
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct MessageHierarchy {
    pub name: String,
    pub ancestors: Vec<String>,
    pub concrete: bool,
    pub complete: bool,
}

#[derive(Default)]
pub struct Evidence {
    /// None means the stock locator table is unavailable. A key with no value has an unresolved service.
    pub messenger_senders: Option<std::collections::BTreeMap<String, Option<String>>>,
    pub message_hierarchies: Vec<MessageHierarchy>,
    pub declarations: Vec<Declaration>,
    pub inherited_methods: Vec<InheritedMethod>,
    pub occurrences: Vec<Occurrence>,
    pub coverage: Vec<Coverage>,
    pub route_references: Vec<RouteReference>,
    /// The subset of PHP gaps that leave application code unread.
    pub application_gaps: Vec<Gap>,
    /// Inputs outside application PHP that can hide a route reference.
    pub route_gaps: Vec<Gap>,
    /// The PHP files of the application that were read, as in PHP locators.
    pub application_files: std::collections::BTreeSet<String>,
    pub workflows: Vec<Workflow>,
    /// Set when `workflows` is unusable because a workflow definition could not be read.
    pub workflow_failure: Option<SourceFailure>,
    /// The class of the first parameter of an application method or function.
    /// A callable without exactly one native class type there has no entry.
    pub first_parameter_classes: std::collections::BTreeMap<Identity, Identity>,
    /// The classes that `new` expressions in application PHP construct.
    pub constructed_classes: std::collections::BTreeSet<Identity>,
    /// The number of files read from the Composer `autoload-dev` paths. Only extraction for
    /// `analyze` reads them, for `deprecations` and to decide `certain_errors`.
    pub development_files: usize,
    /// The gaps that leave `autoload-dev` code unread.
    pub development_gaps: Vec<Gap>,
    /// Deprecated uses in application and `autoload-dev` PHP. Only extraction for `analyze`
    /// collects them.
    pub deprecations: std::collections::BTreeSet<MagoIssue>,
    /// Entity properties that application PHP maps with Doctrine attributes. Only extraction
    /// for `analyze` collects them.
    pub mapped_properties: std::collections::BTreeSet<MappedProperty>,
    /// Expressions in application PHP that throw a PHP `Error` whenever they run. Only
    /// extraction for `analyze` collects them.
    pub certain_errors: std::collections::BTreeSet<MagoIssue>,
    /// Expressions that would be in `certain_errors` if all PHP had been read.
    pub undecided_errors: std::collections::BTreeSet<Undecided>,
    /// The places that can name a Twig template. Only extraction for `analyze` collects them.
    pub template_names: std::collections::BTreeSet<TemplateName>,
    /// Calls that load a template with an unknown name, and configuration that was not read.
    /// Such a call in a template has the file of this template as its source.
    pub undecided_template_names: std::collections::BTreeSet<Undecided>,
    /// The templates of the project under the loader roots.
    pub templates: std::collections::BTreeSet<Template>,
    /// The vendor templates whose path in locators is relative to the project. They replace no
    /// other template.
    pub vendor_templates: std::collections::BTreeSet<Template>,
    /// Every route of the router. Only extraction for `analyze` reads them.
    pub routes: std::collections::BTreeSet<LoadedRoute>,
    /// The names for which the loader opens a template that is not in `templates`, such as a
    /// vendor template.
    pub other_template_names: std::collections::BTreeSet<String>,
    /// Set when the container finds anonymous Twig components of Symfony UX. Only extraction
    /// for `analyze` reads it.
    pub component_templates: Option<ComponentTemplates>,
    /// Set when the loader roots of Twig could not be read, so that `templates` is empty.
    pub twig_failure: Option<SourceFailure>,
}

impl Evidence {
    fn is_application(&self, declaration: &Declaration) -> bool {
        matches!(&declaration.locator, Some(Locator::Php { path, .. }) if self.application_files.contains(path))
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct LoadedRoute {
    pub name: String,
    /// The text of `_controller`. None when the route has none or it is no text.
    pub controller: Option<String>,
}

/// A directory of templates that the Twig loader reads. A directory of several namespaces is one
/// root in each, and the roots of a namespace keep the order of the loader.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TemplateRoot {
    /// Without `@`. None is the main namespace.
    pub namespace: Option<String>,
    /// Relative to the project, or absolute when Console reports a directory outside it.
    pub path: String,
    pub locator: Locator,
}

#[derive(Clone, Debug, Serialize)]
pub struct SourceFailure {
    pub producer: Producer,
    pub reason: Cow<'static, str>,
}
