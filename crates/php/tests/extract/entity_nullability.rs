use super::Project;
use std::fs;
use symgraph_graph::{Evidence, Locator, MappedProperty, NullRejection};
use symgraph_php::{TargetVersion, extract, extract_for_analysis};

/// The Doctrine constructors in the order of ORM 3.x. ORM 2.20 has no `deferrable` parameter.
const DOCTRINE: &str = r#"<?php
namespace Doctrine\ORM\Mapping;
#[\Attribute] final class Id {}
#[\Attribute] final class Embedded {}
#[\Attribute] final class Column {
    public function __construct(?string $name = null, ?string $type = null, bool $nullable = false) {}
}
#[\Attribute] final class ManyToOne { public function __construct(?string $targetEntity = null) {} }
#[\Attribute] final class OneToMany { public function __construct(?string $targetEntity = null) {} }
#[\Attribute] final class OneToOne {
    public function __construct(?string $targetEntity = null, ?string $mappedBy = null) {}
}
final class Types { public const SIMPLE_ARRAY = 'simple_array'; public const JSON = 'json'; }
trait JoinColumnProperties {
    public function __construct(
        ?string $name = null,
        ?string $referencedColumnName = null,
        ?bool $deferrable = null,
        bool $unique = false,
        ?bool $nullable = null,
    ) {}
}
#[\Attribute] final class JoinColumn { use JoinColumnProperties; }
"#;

fn project(source: &str) -> Project {
    let project = Project::new(source);
    fs::create_dir_all(project.0.join("vendor/doctrine")).unwrap();
    fs::write(project.0.join("vendor/doctrine/mapping.php"), DOCTRINE).unwrap();
    project
}

fn text<'a>(source: &'a str, locator: &Locator) -> &'a str {
    let Locator::Php {
        path, start, end, ..
    } = locator
    else {
        panic!("PHP locator required")
    };
    assert_eq!(path, "src/app.php");
    &source[*start as usize..*end as usize]
}

/// The outcome of every mapped property, in source order: `accepted`, `property`, the methods
/// that reject null, or the undecided reason.
fn outcomes(source: &str, evidence: &Evidence) -> Vec<(String, String)> {
    let outcome = |mapped: &MappedProperty| match &mapped.rejections {
        Err(reason) => (*reason).to_owned(),
        Ok(rejections) if rejections.is_empty() => "accepted".to_owned(),
        Ok(rejections) => {
            let mut rejections: Vec<_> = rejections
                .iter()
                .map(|rejection| match rejection {
                    NullRejection::Property => "property".to_owned(),
                    NullRejection::Getter { method, locator } => {
                        assert!(method.name.ends_with(text(source, locator)));
                        method.name.clone()
                    }
                })
                .collect();
            rejections.sort();
            rejections.join(" ")
        }
    };
    let mut mapped: Vec<_> = evidence.mapped_properties.iter().collect();
    mapped.sort_by_key(|mapped| match &mapped.locator {
        Locator::Php { start, .. } => *start,
        _ => panic!("PHP locator required"),
    });
    mapped
        .into_iter()
        .map(|mapped| {
            let name = text(source, &mapped.locator);
            assert_eq!(
                mapped.property.name,
                format!("{}::{name}", mapped.class.name)
            );
            (mapped.property.name.clone(), outcome(mapped))
        })
        .collect()
}

fn assert_outcomes(source: &str, evidence: &Evidence, expected: &[(&str, &str)]) {
    let expected: Vec<_> = expected
        .iter()
        .map(|(name, outcome)| ((*name).to_owned(), (*outcome).to_owned()))
        .collect();
    assert_eq!(outcomes(source, evidence), expected);
}

#[test]
fn mapping_arguments_decide_whether_the_database_allows_null() {
    // Every property rejects null, so `property` means that the mapping allows it.
    let source = r#"<?php
use Doctrine\ORM\Mapping as ORM;
class E {
    #[ORM\Id, ORM\Column(nullable: true)] private int $id;
    #[ORM\Id, ORM\ManyToOne] private E $idAssociation;
    #[ORM\Embedded] private E $embedded;
    #[ORM\OneToMany] private E $many;
    #[Other\Column(nullable: true)] private string $foreign;
    #[ORM\Column] private string $default;
    #[ORM\Column(nullable: false)] private string $false;
    #[ORM\Column(nullable: true)] private string $true;
    #[\doctrine\orm\mapping\COLUMN('c', 'string', \TRUE)] private string $positional;
    #[ORM\Column(nullable: UNKNOWN)] private string $unknown;
    #[ORM\Column('c', 'string', false, true)] private string $unbound;
    #[ORM\Column(type: 'simple_array', nullable: true)] private array $list;
    #[ORM\Column(type: ORM\Types::SIMPLE_ARRAY, nullable: true)] private array $listConstant;
    #[ORM\Column(type: ORM\Types::JSON, nullable: true)] private array $json;
    #[ORM\ManyToOne] private E $association;
    #[ORM\ManyToOne, ORM\JoinColumn] private E $joinDefault;
    #[ORM\ManyToOne, ORM\JoinColumn(nullable: null)] private E $joinNull;
    #[ORM\ManyToOne, ORM\JoinColumn(nullable: false)] private E $joinFalse;
    #[ORM\ManyToOne, ORM\JoinColumn(nullable: false), ORM\JoinColumn(nullable: true)] private E $joinAny;
    #[ORM\ManyToOne, ORM\JoinColumn(nullable: UNKNOWN)] private E $joinUnknown;
    #[ORM\ManyToOne, ORM\JoinColumn('c', 'id', false, false)] private E $joinPositional;
    #[ORM\OneToOne] private E $owning;
    #[ORM\OneToOne(mappedBy: null)] private E $owningNull;
    #[ORM\OneToOne(mappedBy: 'owning')] private E $inverse;
    #[ORM\OneToOne(E::class, 'owning')] private E $inversePositional;
    #[ORM\OneToOne(mappedBy: UNKNOWN)] private E $inverseUnknown;
}
"#;
    let project = project(source);
    let unknown = "mapping_nullable_unknown";
    let mut expected = [
        ("E::$default", "accepted"),
        ("E::$false", "accepted"),
        ("E::$true", "property"),
        ("E::$positional", "property"),
        ("E::$unknown", unknown),
        ("E::$unbound", unknown),
        ("E::$list", "accepted"),
        ("E::$listConstant", "accepted"),
        ("E::$json", "property"),
        ("E::$association", "property"),
        ("E::$joinDefault", "property"),
        ("E::$joinNull", "property"),
        ("E::$joinFalse", "accepted"),
        ("E::$joinAny", "property"),
        ("E::$joinUnknown", unknown),
        ("E::$joinPositional", "property"),
        ("E::$owning", "property"),
        ("E::$owningNull", "property"),
        ("E::$inverseUnknown", unknown),
    ];
    let target = TargetVersion::default();
    let evidence = extract_for_analysis(&project.0, target).unwrap();
    assert_outcomes(source, &evidence, &expected);
    assert!(
        extract(&project.0).unwrap().mapped_properties.is_empty(),
        "queries do not collect mappings"
    );

    // The fourth argument is `nullable` in ORM 2.20.
    let older = DOCTRINE.replace("        ?bool $deferrable = null,\n", "");
    fs::write(project.0.join("vendor/doctrine/mapping.php"), older).unwrap();
    expected[15].1 = "accepted";
    let evidence = extract_for_analysis(&project.0, target).unwrap();
    assert_outcomes(source, &evidence, &expected);

    // Positions have no meaning without the attribute class.
    fs::remove_file(project.0.join("vendor/doctrine/mapping.php")).unwrap();
    expected[3].1 = unknown;
    // The constant is declared next to the attribute classes.
    expected[7].1 = "property";
    expected[15].1 = unknown;
    let evidence = extract_for_analysis(&project.0, target).unwrap();
    let mut expected = expected.to_vec();
    expected.insert(18, ("E::$inversePositional", unknown));
    assert_outcomes(source, &evidence, &expected);
}

#[test]
fn native_types_of_the_property_and_its_getters_decide() {
    let source = r#"<?php
use Doctrine\ORM\Mapping as ORM;
#[ORM\MappedSuperclass]
abstract class Base {
    #[ORM\Column(nullable: true)] protected ?string $shared;
    #[ORM\Column(nullable: true)] private ?string $hidden;
    abstract public function getAbstract(): string;
}
trait Named {
    #[ORM\Column(nullable: true)] private ?string $name;
    #[ORM\Column(nullable: true)] private string $label = '';
    public function getName(): string { return $this->name; }
    public function getLabel(): string { return $this->label; }
}
class E extends Base {
    use Named;
    private ?string $unmapped;
    /** @var string */
    #[ORM\Column(nullable: true)] private $untyped;
    /** @var string */
    #[ORM\Column(nullable: true)] private ?string $documented;
    #[ORM\Column(nullable: true)] private mixed $anything;
    #[ORM\Column(type: 'simple_array', nullable: true)] private ?array $list;
    #[ORM\Column] private ?string $required;
    #[ORM\ManyToOne, ORM\JoinColumn(nullable: false)] private ?E $owner;
    public function __construct(#[ORM\Column(nullable: true)] private string $promoted) {}
    public function getShared(): string { return $this->shared; }
    public function alsoShared(): string { /* comment */ return ($this->shared); }
    public function getHidden(): string { return $this->hidden; }
    public function getUnmapped(): string { return $this->unmapped; }
    public function getUntyped(): string { return $this->untyped; }
    /** @return string */
    public function getDocumented() { return $this->documented; }
    public function getNullable(): ?string { return $this->documented; }
    public function getCast(): string { return (string) $this->documented; }
    public function getGuarded(): string { if (!$this->documented) { throw new \Exception(); } return $this->documented; }
    public function getOther(E $other): string { return $other->documented; }
    public function getAnything(): string|int { return $this->anything; }
    public function getAbstract(): string { return ''; }
    public function getList(): array { return $this->list; }
    public function getRequired(): ?string { return $this->required; }
    public function getOwner(): E { return $this->owner; }
}
"#;
    let project = project(source);
    let evidence = extract_for_analysis(&project.0, TargetVersion::default()).unwrap();
    assert_outcomes(
        source,
        &evidence,
        &[
            ("Base::$shared", "E::alsoShared E::getShared"),
            ("Base::$hidden", "accepted"),
            ("Named::$name", "Named::getName"),
            ("Named::$label", "property"),
            ("E::$untyped", "E::getUntyped"),
            ("E::$documented", "accepted"),
            ("E::$anything", "E::getAnything"),
            ("E::$list", "accepted"),
            ("E::$required", "accepted"),
            ("E::$owner", "accepted"),
            ("E::$promoted", "property"),
        ],
    );
}

#[test]
fn hooks_on_a_property_or_its_redeclaration_leave_it_undecided() {
    let source = r#"<?php
use Doctrine\ORM\Mapping as ORM;
class Hooked {
    #[ORM\Column(nullable: true)]
    public ?string $read { get => $this->read ?? ''; }
    #[ORM\Column(nullable: true)]
    public string $written { set(?string $value) { $this->written = $value ?? ''; } }
    #[ORM\Column]
    public string $required { get => $this->required; }
}
trait Shared { #[ORM\Column(nullable: true)] public string $shared = ''; }
trait Nested { use Shared; }
class Base {
    use Nested;
    #[ORM\Column(nullable: true)] protected string $redeclared = '';
    #[ORM\Column(nullable: true)] private string $private = '';
    #[ORM\Column(nullable: true)] public string $plain = '';
}
class Middle extends Base {}
class Child extends Middle {
    public string $shared = '' { get => $this->shared; }
    public string $redeclared = '' { get => $this->redeclared; }
    public string $private = '' { get => $this->private; }
    public string $plain = 'x';
}
"#;
    let project = project(source);
    let evidence = extract_for_analysis(&project.0, TargetVersion::default()).unwrap();
    assert_outcomes(
        source,
        &evidence,
        &[
            ("Hooked::$read", "property_hook"),
            ("Hooked::$written", "property_hook"),
            ("Hooked::$required", "accepted"),
            ("Shared::$shared", "property_hook"),
            ("Base::$redeclared", "property_hook"),
            ("Base::$private", "property"),
            ("Base::$plain", "property"),
        ],
    );
}
