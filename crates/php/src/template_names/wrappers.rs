//! Calls of the method that composes a name from its parameters.
//!
//! Mago resolves each call but has no index of the calls of a method, so it is built here. No code
//! tells whether these are all calls, so a name with unknown parameters stays beside them.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use mago_analyzer::artifacts::editor::MethodReference;
use mago_codex::{
    identifier::method::MethodIdentifier,
    metadata::{CodebaseMetadata, class_like::ClassLikeMetadata},
    ttype::union::TUnion,
};
use mago_php_version::PHPVersion;
use mago_span::{HasSpan, Span};
use mago_syntax::cst::*;
use symgraph_graph::Identity;

use super::{
    Sites,
    members::{MemberKey, Members},
    objects::{
        Classes, Object, ObjectId, RuntimeClasses, contains_code, instances, is_concrete, lower,
        trait_users,
    },
    sequences::{Member, Part, Reader, Sequence, combinations, default_values, literals, unknown},
};
use crate::{
    arguments::{CallShape, known_strings, metadata_signature},
    facts::enclosing_class,
    resolution::{descendant_methods, is_private_method, method_overrides},
};

/// More calls than this on the way to the values of one name are not followed.
const MAX_CALLS: usize = 4096;

/// The calls of application methods, and their getters and property writes.
#[derive(Default)]
pub(super) struct Accesses {
    calls: BTreeMap<MethodIdentifier, Vec<Rc<CallSite>>>,
    pub(super) members: Members,
}

struct CallSite {
    /// The method around the call, whose parameters and `$this` the values can use.
    caller: Option<MethodIdentifier>,
    /// The symbol around the call, also when the call stands in a closure.
    source: Option<Identity>,
    /// The method that the call certainly reaches. The other targets are only possible.
    resolved: Option<MethodIdentifier>,
    /// None when Mago does not know all classes of the object.
    receiver: Option<Object>,
    /// None is an unknown value.
    positional: Vec<Option<Vec<Sequence>>>,
    shape: CallShape<Vec<Sequence>>,
}

impl<'x, 'arena> Sites<'x, '_, 'arena> {
    /// Records a call that can reach `targets`.
    fn call(
        &mut self,
        span: Span,
        (targets, resolved): (BTreeSet<MethodIdentifier>, Option<MethodIdentifier>),
        receiver: Option<Object>,
        (positional, shape): (Vec<Option<Vec<Sequence>>>, CallShape<Vec<Sequence>>),
    ) {
        let site = Rc::new(CallSite {
            caller: self.scopes.last().and_then(|scope| scope.method),
            source: self.site(span, false).symbol().cloned(),
            resolved,
            receiver,
            positional,
            shape,
        });
        for target in targets {
            let calls = &mut self.out.accesses.calls;
            calls.entry(target).or_default().push(Rc::clone(&site));
        }
    }

    /// The values that a call passes, when Mago analyzed it.
    fn passed(
        &mut self,
        arguments: &ArgumentList<'arena>,
    ) -> (Vec<Option<Vec<Sequence>>>, CallShape<Vec<Sequence>>) {
        let tail = self
            .source
            .analysis
            .zip(self.source.types())
            .map(|(analysis, types)| {
                let spread = |_: &Expression<'_>, ty: &TUnion| known_strings(ty).map(literals);
                (analysis.version, types, spread)
            });
        let reader = self.reader();
        CallShape::decompose(arguments, |argument| known_values(&reader, argument), tail)
    }

    pub(super) fn method_call(&mut self, call: &Call<'arena>) {
        let (object, selector) = match call {
            Call::Function(_) => return,
            Call::Method(call) => (call.object, &call.method),
            Call::NullSafeMethod(call) => (call.object, &call.method),
            Call::StaticMethod(call) => (call.class, &call.method),
        };
        let Some(analysis) = self.source.analysis else {
            return;
        };
        let references = analysis.methods.at(call.span().to_offset_tuple());
        let descendants = descendant_methods(
            analysis.metadata,
            analysis.artifacts,
            (object, selector),
            enclosing_class(analysis.scopes, call.span()),
            matches!(call, Call::StaticMethod(_)),
        );
        // The rule for the calls of the graph.
        let resolved = match references {
            [reference] if !reference.uncertain => Some(reference.method),
            _ => None,
        };
        let targets: BTreeSet<_> = references
            .iter()
            // `__call` gets other arguments than those written here.
            .filter(|reference| !reference.magic)
            .flat_map(|reference| targets(analysis.metadata, reference, object))
            .chain(descendants)
            .filter(|method| is_application(analysis.metadata, method))
            .collect();
        if !targets.is_empty() {
            let passed = self.passed(call.get_argument_list());
            let receiver = called_object(&self.reader(), object);
            self.call(call.span(), (targets, resolved), receiver, passed);
        }
    }

    /// `new`, which calls a constructor.
    pub(super) fn construction(&mut self, new: &Instantiation<'arena>) {
        let reader = self.reader();
        let Some((constructed, classes)) = reader.constructed(new.class) else {
            return;
        };
        let targets = reader.constructors(&constructed);
        if !targets.is_empty() {
            let passed = new
                .argument_list
                .as_ref()
                .map(|arguments| self.passed(arguments))
                .unwrap_or_default();
            let receiver = Object::other(ObjectId::unnamed(), classes);
            self.call(new.span(), only(targets), Some(receiver), passed);
        }
    }

    /// `new class(...)`, whose class was just entered.
    pub(super) fn anonymous_construction(&mut self, class: &AnonymousClass<'arena>) {
        let Some(constructed) = self.source.analysis.and_then(|analysis| {
            let metadata = analysis.metadata;
            metadata.get_anonymous_class(analysis.file, class.span())
        }) else {
            return;
        };
        let targets = self.reader().constructors(&[constructed]);
        if targets.is_empty() {
            return;
        }
        let arguments = class
            .argument_list
            .iter()
            .flat_map(|list| list.arguments.iter());
        let is_positional = |argument: &PartialArgument<'_>| matches!(argument, PartialArgument::Positional(argument) if argument.ellipsis.is_none());
        let shape = CallShape {
            invalid: !arguments.clone().all(is_positional),
            ..CallShape::default()
        };
        let reader = self.reader();
        let positional = arguments
            .map(|argument| known_values(&reader, argument.value()?))
            .collect();
        let receiver = Object::other(ObjectId::unnamed(), Classes::exactly(&[constructed]));
        self.call(
            class.span(),
            only(targets),
            Some(receiver),
            (positional, shape),
        );
    }
}

impl<'x, 'arena> Reader<'x, '_, 'arena> {
    /// The application constructors that objects of `classes` run.
    fn constructors(&self, classes: &[&ClassLikeMetadata]) -> BTreeSet<MethodIdentifier> {
        let metadata = self.source.analysis.map(|analysis| analysis.metadata);
        classes
            .iter()
            .filter_map(|class| constructor(class))
            .filter(|method| metadata.is_some_and(|metadata| is_application(metadata, method)))
            .collect()
    }

    /// The classes that `new` with a name or a keyword constructs, also as those of its object.
    /// None for another expression and without Mago.
    pub(super) fn constructed(
        &self,
        class: &Expression<'arena>,
    ) -> Option<(Vec<&'x ClassLikeMetadata>, Classes)> {
        let metadata = self.source.analysis?.metadata;
        let around = || metadata.get_class_like(self.class?);
        let classes = match class.unparenthesized() {
            Expression::Identifier(name) => {
                vec![metadata.get_class_like(self.source.names.get(name))?]
            }
            Expression::Self_(_) => users(metadata, around()?),
            Expression::Parent(_) => users(metadata, around()?)
                .iter()
                .filter_map(|class| metadata.get_class_like(class.direct_parent_class?.as_ref()))
                .collect(),
            Expression::Static(_) => {
                let name = around()?.name;
                let classes = Classes::one_of(vec![lower(name.as_ref())]);
                let mut constructed = instances(metadata, name.as_ref());
                constructed.retain(|class| is_concrete(class));
                return Some((constructed, classes));
            }
            _ => return None,
        };
        let exact = Classes::exactly(&classes);
        Some((classes, exact))
    }
}

/// The constructors that `new` can run, and the one that it certainly runs.
fn only(
    targets: BTreeSet<MethodIdentifier>,
) -> (BTreeSet<MethodIdentifier>, Option<MethodIdentifier>) {
    let resolved = targets.first().copied().filter(|_| targets.len() == 1);
    (targets, resolved)
}

fn known_values<'arena>(
    reader: &Reader<'_, '_, 'arena>,
    argument: &Expression<'arena>,
) -> Option<Vec<Sequence>> {
    let values = reader.sequences(argument);
    (values != unknown()).then_some(values)
}

/// The class that `self` is in the code of `class`, or every one for a trait.
fn users<'a>(
    metadata: &'a CodebaseMetadata,
    class: &'a ClassLikeMetadata,
) -> Vec<&'a ClassLikeMetadata> {
    if class.kind.is_trait() {
        trait_users(metadata, class)
            .filter(|user| contains_code(metadata, user, class))
            .collect()
    } else {
        vec![class]
    }
}

/// The constructor that objects of `class` run.
fn constructor(class: &ClassLikeMetadata) -> Option<MethodIdentifier> {
    class
        .declaring_method_ids
        .iter()
        .find(|(name, _)| (name.as_ref() as &[u8]) == b"__construct")
        .map(|(_, method)| *method)
}

fn is_application(metadata: &CodebaseMetadata, method: &MethodIdentifier) -> bool {
    metadata
        .get_method_by_id(method)
        .is_some_and(|method| method.flags.is_user_defined())
}

/// The object that is `$this` in the called method.
fn called_object<'arena>(
    reader: &Reader<'_, '_, 'arena>,
    object: &Expression<'arena>,
) -> Option<Object> {
    let is_same = matches!(
        object.unparenthesized(),
        Expression::Parent(_) | Expression::Self_(_) | Expression::Static(_)
    ) && reader.scope.is_some_and(|scope| scope.method.is_some());
    if is_same {
        Some(Object::This)
    } else {
        reader.object(object)
    }
}

/// The declared method and the overrides that the receiver can have.
fn targets(
    metadata: &CodebaseMetadata,
    reference: &MethodReference,
    object: &Expression<'_>,
) -> Vec<MethodIdentifier> {
    let mut targets = vec![reference.method];
    if !is_private_method(metadata, &reference.method) {
        // `static` can be a descendant, unlike a named class.
        let reference = MethodReference {
            static_access: reference.static_access
                && !matches!(object.unparenthesized(), Expression::Static(_)),
            ..*reference
        };
        targets.extend(
            method_overrides(metadata, &reference, object)
                .into_iter()
                .filter(|method| !is_private_method(metadata, method)),
        );
    }
    // Mago resolves a call in a trait to the method of the trait. A class that uses it can
    // declare another one.
    let selector = reference.method.get_method_name();
    if let Some(receiver) = metadata.get_class_like(reference.receiver_class.as_ref())
        && receiver.kind.is_trait()
    {
        let classes = if matches!(object.unparenthesized(), Expression::Self_(_)) {
            users(metadata, receiver)
        } else {
            trait_users(metadata, receiver).collect()
        };
        targets.extend(classes.into_iter().filter_map(|class| {
            let method = *class.declaring_method_ids.get(&selector)?;
            // The code of the trait has no access to a private method elsewhere.
            let is_reached = !is_private_method(metadata, &method)
                || contains_code(metadata, class, receiver)
                    && metadata
                        .get_class_like(method.get_class_name().as_ref())
                        .is_some_and(|declaring| contains_code(metadata, class, declaring));
            is_reached.then_some(method)
        }));
    }
    targets
}

impl Accesses {
    /// `metadata` holds every class whose code was read here.
    pub(super) fn wrappers(self, metadata: &CodebaseMetadata, version: PHPVersion) -> Wrappers<'_> {
        Wrappers {
            accesses: self,
            metadata,
            version,
            objects: RuntimeClasses::new(metadata),
            values: BTreeMap::new(),
        }
    }
}

pub(super) struct Wrappers<'a> {
    pub(super) accesses: Accesses,
    pub(super) metadata: &'a CodebaseMetadata,
    version: PHPVersion,
    pub(super) objects: RuntimeClasses<'a>,
    /// The values of a member for the runtime class of its object. None while they are read.
    pub(super) values: BTreeMap<MemberKey, Option<Rc<Vec<Sequence>>>>,
}

/// How a value reaches the place of a name.
#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Given {
    /// It is written there.
    Here,
    /// A part is unknown or comes from a getter or a property, whose origin is not followed.
    Unseen,
    /// The code around the last call on the way gave it. None when a call on the way reaches its
    /// method only possibly.
    Call(Option<Identity>),
}

/// The way from a name through the calls of its methods.
struct Way {
    methods: Vec<MethodIdentifier>,
    /// How many more calls can be followed.
    calls: usize,
    /// The values found so far, without parameters and members.
    found: BTreeSet<(Sequence, Given)>,
}

impl Wrappers<'_> {
    /// The values that `sequences` can have in `method`, where `this` is `$this`. The values
    /// contain only text and unknown parts. Beside its known values, every parameter and member
    /// also stays an unknown part.
    pub(super) fn resolve(
        &mut self,
        method: Option<MethodIdentifier>,
        this: &Classes,
        sequences: &[Sequence],
    ) -> Vec<Sequence> {
        let given = self.given(method, this, sequences);
        let values: BTreeSet<_> = given.into_iter().map(|(value, _)| value).collect();
        values.into_iter().collect()
    }

    /// The values of [`Self::resolve`], each with every way that it is given.
    pub(super) fn given(
        &mut self,
        method: Option<MethodIdentifier>,
        this: &Classes,
        sequences: &[Sequence],
    ) -> BTreeSet<(Sequence, Given)> {
        let mut way = Way {
            methods: Vec::new(),
            calls: MAX_CALLS,
            found: BTreeSet::new(),
        };
        for sequence in sequences {
            self.follow(method, this, sequence, Given::Here, &mut way);
        }
        way.found
    }

    fn follow(
        &mut self,
        method: Option<MethodIdentifier>,
        this: &Classes,
        sequence: &Sequence,
        given: Given,
        way: &mut Way,
    ) {
        let is_parameter = |part: &Part| matches!(part, Part::Parameter(_));
        if let Some(method) = method
            && sequence.iter().any(is_parameter)
            && !way.methods.contains(&method)
            && let Some(calls) = self.accesses.calls.get(&method).cloned()
            && calls.len() <= way.calls
        {
            way.calls -= calls.len();
            way.methods.push(method);
            for call in calls {
                self.follow_call((method, &given), &call, this, sequence, way);
            }
            way.methods.pop();
        }
        let open = sequence
            .iter()
            .map(|part| {
                if is_parameter(part) {
                    Part::Unknown
                } else {
                    part.clone()
                }
            })
            .collect();
        let is_seen = |part: &Part| !matches!(part, Part::Parameter(_) | Part::Member(_));
        let given = if sequence.iter().all(is_seen) {
            given
        } else {
            Given::Unseen
        };
        let values = self.member_values(&open, this);
        way.found
            .extend(values.into_iter().map(|value| (value, given.clone())));
    }

    /// Replaces the parameters with the arguments of `call` and continues in its method.
    fn follow_call(
        &mut self,
        (method, given): (MethodIdentifier, &Given),
        call: &CallSite,
        this: &Classes,
        sequence: &Sequence,
        way: &mut Way,
    ) {
        let own = Classes::of_this(call.caller);
        // The receiver of a call of an unknown object still has the class of the method.
        let (object, caller_this) = match &call.receiver {
            Some(Object::This) => (Object::This, this.and(&own)),
            Some(Object::Other(known)) => (
                Object::other(known.id.clone(), known.classes.and(this)),
                own,
            ),
            None => (Object::other(ObjectId::unnamed(), this.clone()), own),
        };
        let classes = object.classes(&caller_this);
        // The call of an object of another class.
        if self.objects.is_impossible(classes) {
            return;
        }
        let is_resolved = call.resolved == Some(method) && *given != Given::Call(None);
        let given = Given::Call(call.source.clone().filter(|_| is_resolved));
        for sequence in self.with_arguments(method, call, sequence, &object) {
            let sequence = with_classes(&sequence, &object);
            self.follow(call.caller, &caller_this, &sequence, given.clone(), way);
        }
    }

    /// The names that the arguments of `call` give. A parameter has the same value everywhere
    /// in one name.
    fn with_arguments(
        &self,
        method: MethodIdentifier,
        call: &CallSite,
        sequence: &Sequence,
        this: &Object,
    ) -> Vec<Sequence> {
        let declared = self.metadata.get_method_by_id(&method);
        let signature =
            declared.and_then(|declared| metadata_signature(&declared.parameters, self.version));
        let bound = signature
            .as_ref()
            .and_then(|signature| call.shape.bind(&call.positional, signature));
        let argument = |index: usize| -> Option<Vec<Sequence>> {
            let bound = bound.as_ref()?;
            if bound.definitely_omitted(index) {
                let default = declared?.parameters.get(index)?.default_type.as_ref()?;
                return Some(default_values(&default.type_union));
            }
            bound.explicit.get(index).copied().flatten().cloned()
        };
        let used: BTreeSet<_> = sequence
            .iter()
            .filter_map(|part| match part {
                Part::Parameter(index) => Some(*index),
                _ => None,
            })
            .collect();
        let values = used
            .iter()
            .map(|&index| argument(index).unwrap_or_else(unknown));
        combinations(values, |_| vec![Part::Unknown])
            .into_iter()
            .map(|choice| {
                let choice: BTreeMap<_, _> = used.iter().zip(choice).collect();
                sequence
                    .iter()
                    .flat_map(|part| match part {
                        Part::Parameter(index) => choice[index].clone(),
                        Part::Member(member) => vec![Part::Member(Member {
                            object: member.object.in_caller(this),
                            ..member.clone()
                        })],
                        part => vec![part.clone()],
                    })
                    .collect()
            })
            .collect()
    }
}

/// Applies what is known about the class of `object` to each place of `sequence` that uses it.
pub(super) fn with_classes(sequence: &Sequence, object: &Object) -> Sequence {
    sequence
        .iter()
        .map(|part| match (part, object) {
            (Part::Member(member), Object::Other(known)) if member.object.is_same(object) => {
                let classes = member.object.classes(&known.classes).and(&known.classes);
                Part::Member(Member {
                    object: Object::other(known.id.clone(), classes),
                    ..member.clone()
                })
            }
            _ => part.clone(),
        })
        .collect()
}
