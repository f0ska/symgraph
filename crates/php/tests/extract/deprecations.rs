use super::Project;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use symgraph_graph::{Evidence, Locator};
use symgraph_php::{TargetVersion, extract, extract_for_analysis};

/// The code, the source text and the enclosing symbol of every deprecated use.
fn deprecations<'a>(source: &'a str, evidence: &'a Evidence) -> Vec<(&'a str, &'a str, &'a str)> {
    evidence
        .deprecations
        .iter()
        .map(|deprecation| {
            let Locator::Php {
                path, start, end, ..
            } = &deprecation.locator
            else {
                panic!("PHP locator required")
            };
            assert_eq!(path, "src/app.php");
            (
                deprecation.code,
                &source[*start as usize..*end as usize],
                deprecation.source.name.as_str(),
            )
        })
        .collect()
}

#[test]
fn deprecated_uses_follow_the_target_version_instead_of_the_project_version() {
    let source = r#"<?php
namespace Demo;
class Api {
    /** @deprecated use n */
    public function documented(): void {}
    #[\Deprecated]
    public function attributed(): void {}
    /** @deprecated */
    public const LIMIT = 1;
    /** @deprecated */
    public int $size = 1;
    public function implicitNull(string $a = null): void {}
}
/** @deprecated */
class Old {}
/** @deprecated */
trait OldTrait {}
/** @deprecated */
const OLD = 1;
class Child extends Old { use OldTrait; }
function symbols(Api $api, \CurlHandle $curl, \finfo $info): void {
    $api->documented();
    $api->attributed();
    new Old();
    echo Api::LIMIT, OLD, $api->size;
    curl_close($curl);
    finfo_close($info);
    $storage = new \SplObjectStorage(); $storage->attach($api);
    $method = new \ReflectionMethod($api, 'documented'); $method->setAccessible(true);
    echo utf8_encode('x'), strftime('%Y');
}
function syntax(mixed $value, int $case): void {
    $integer = (integer) $value;
    $boolean = (boolean) $value;
    switch ($case) { case 1; echo 1; break; }
    $string = 'abc!'; $string++;
    $files = `ls`;
    $lossy = [1.5 => 'a'];
    $huge = [1e30 => 'a'];
}
function ordinary_error(): int { return 'text'; }
function unreachable(int $case): void {
    return;
    switch ($case) { case 1; echo 1; }
}
"#;
    // The version that first deprecates the use, when Mago has one.
    let expected = [
        (
            Some("8.4"),
            "explicit-nullable-param",
            "string $a = null",
            r"Demo\Api::implicitNull",
        ),
        (None, "deprecated-class", "Old", r"Demo\Child"),
        (None, "deprecated-trait", "OldTrait", r"Demo\Child"),
        (
            None,
            "deprecated-method",
            "$api->documented()",
            r"Demo\symbols",
        ),
        (
            None,
            "deprecated-method",
            "$api->attributed()",
            r"Demo\symbols",
        ),
        (None, "deprecated-class", "Old", r"Demo\symbols"),
        (None, "deprecated-class-constant", "LIMIT", r"Demo\symbols"),
        (None, "deprecated-constant", "OLD", r"Demo\symbols"),
        (None, "deprecated-property", "size", r"Demo\symbols"),
        (None, "deprecated-function", "curl_close", r"Demo\symbols"),
        (None, "deprecated-function", "finfo_close", r"Demo\symbols"),
        (
            None,
            "deprecated-method",
            "$storage->attach($api)",
            r"Demo\symbols",
        ),
        (
            None,
            "deprecated-method",
            "$method->setAccessible(true)",
            r"Demo\symbols",
        ),
        (None, "deprecated-function", "utf8_encode", r"Demo\symbols"),
        (None, "deprecated-function", "strftime", r"Demo\symbols"),
        (Some("8.5"), "deprecated-cast", "(integer)", r"Demo\syntax"),
        (Some("8.5"), "deprecated-cast", "(boolean)", r"Demo\syntax"),
        (
            Some("8.5"),
            "deprecated-switch-semicolon",
            ";",
            r"Demo\syntax",
        ),
        (Some("8.3"), "deprecated-feature", "$string", r"Demo\syntax"),
        (
            Some("8.5"),
            "deprecated-shell-execute-string",
            "`ls`",
            r"Demo\syntax",
        ),
        (
            Some("8.1"),
            "implicit-float-to-int-cast",
            "1.5",
            r"Demo\syntax",
        ),
        (
            Some("8.5"),
            "deprecated-switch-semicolon",
            ";",
            r"Demo\unreachable",
        ),
    ];
    let project = Project::new(source);
    fs::write(
        project.0.join("composer.json"),
        r#"{"config":{"platform":{"php":"8.2.0"}}}"#,
    )
    .unwrap();
    let newest = TargetVersion::default();
    for (target, since) in [
        (newest, "8.6"),
        ("8.4.7".parse().unwrap(), "8.4"),
        ("8.3".parse().unwrap(), "8.3"),
        ("8.0".parse().unwrap(), "8.0"),
    ] {
        let evidence = extract_for_analysis(&project.0, target).unwrap();
        let expected: Vec<_> = expected
            .iter()
            .filter(|(first, ..)| first.is_none_or(|first| first <= since))
            .map(|&(_, code, text, symbol)| (code, text, symbol))
            .collect();
        assert_eq!(deprecations(source, &evidence), expected, "{target}");
    }
    assert!(extract(&project.0).unwrap().deprecations.is_empty());
}

#[test]
fn suppression_comments_remove_deprecated_uses() {
    let source = r#"<?php
namespace Demo;
class Api { /** @deprecated */ public function old(): void {} }
function run(Api $api, mixed $value, int $case): void {
    $api->old();
    // @mago-expect analysis:deprecated-method
    $api->old();
    // @mago-ignore lint:deprecated-cast
    $integer = (integer) $value;
    switch ($case) {
        // @mago-ignore lint:deprecated-switch-semicolon
        case 1; echo 1; break;
    }
    // @mago-ignore analysis:deprecated-method
    // @mago-expect lint:deprecated-cast
    echo 'nothing to suppress';
}
"#;
    let project = Project::new(source);
    let evidence = extract_for_analysis(&project.0, TargetVersion::default()).unwrap();
    assert_eq!(
        deprecations(source, &evidence),
        [("deprecated-method", "$api->old()", r"Demo\run")]
    );
}

#[test]
fn development_paths_add_deprecated_uses_and_no_other_evidence() {
    let project = Project::new(
        r#"<?php
namespace Demo;
class Api {
    use Naming;
    /** @deprecated */
    public function old(): void {}
    public function run(): void {}
}
trait Naming { public function rename(): void {} }
function drive(Api $api): void { $api->run(); $api->rename(); }
"#,
    );
    let write = |path: &str, source: &str| {
        let path = project.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    };
    let manifest = |development: &str| {
        let manifest = format!(
            r#"{{"autoload":{{"psr-4":{{"Demo\\":"src/"}}}},"autoload-dev":{development}}}"#
        );
        fs::write(project.0.join("composer.json"), manifest).unwrap();
    };
    // The test double overrides an application method, and `Copy.php` repeats an application trait.
    write(
        "tests/ApiTest.php",
        r#"<?php
namespace Demo\Tests;
class ApiDouble extends \Demo\Api { public function run(): void { $this->old(); } }
"#,
    );
    write("tests/Broken.php", "<?php function broken( {");
    write(
        "tests/Copy.php",
        "<?php namespace Demo; trait Naming { public function rename(int $changed): void {} }",
    );
    write(
        "vendor/demo/package/tests/Helper.php",
        r"<?php function helper(\Demo\Api $api): void { $api->old(); }",
    );
    write("tests/Unreadable.php", "<?php");
    write("tests/closed/Hidden.php", "<?php");
    let mode = |path: &str, mode| {
        fs::set_permissions(project.0.join(path), fs::Permissions::from_mode(mode)).unwrap();
    };
    let target = TargetVersion::default();

    manifest("{}");
    let without = extract_for_analysis(&project.0, target).unwrap();
    assert!(without.deprecations.is_empty());
    assert_eq!(without.development_files, 0);

    manifest(
        r#"{"psr-4":{"Demo\\Tests\\":["tests/","missing/"],"Demo\\":"src/","Package\\Tests\\":"vendor/demo/package/tests/"}}"#,
    );
    mode("tests/Unreadable.php", 0o000);
    mode("tests/closed", 0o000);
    let with = extract_for_analysis(&project.0, target);
    mode("tests/closed", 0o700);
    let with = with.unwrap();
    let uses: Vec<_> = with
        .deprecations
        .iter()
        .map(|deprecation| {
            let Locator::Php { path, line, .. } = &deprecation.locator else {
                panic!("PHP locator required")
            };
            (
                deprecation.code,
                path.as_str(),
                *line,
                deprecation.source.name.as_str(),
            )
        })
        .collect();
    assert_eq!(
        uses,
        [(
            "deprecated-method",
            "tests/ApiTest.php",
            3,
            r"Demo\Tests\ApiDouble::run"
        )]
    );
    assert_eq!(with.development_files, 2);
    let gaps: BTreeSet<_> = with.development_gaps.iter().map(|gap| gap.reason).collect();
    assert_eq!(
        gaps,
        [
            "composer_development_root_unavailable",
            "php_directory_unreadable",
            "php_file_unreadable",
            "php_parse_error",
        ]
        .into()
    );
    assert_eq!(with.development_gaps.len(), 4);

    // Extraction does not order these two lists.
    let sorted = |evidence: &Evidence| {
        let mut declarations = evidence.declarations.clone();
        declarations.sort();
        let hierarchies: BTreeSet<_> = evidence
            .message_hierarchies
            .iter()
            .map(|hierarchy| format!("{hierarchy:?}"))
            .collect();
        (declarations, hierarchies)
    };
    assert_eq!(sorted(&with), sorted(&without));
    assert_eq!(with.occurrences, without.occurrences);
    assert_eq!(with.inherited_methods, without.inherited_methods);
    assert_eq!(with.constructed_classes, without.constructed_classes);
    assert_eq!(with.application_files, without.application_files);
    assert_eq!(with.application_gaps, without.application_gaps);
    assert_eq!(with.coverage[0].counts, without.coverage[0].counts);
    assert!(with.inherited_methods.iter().any(|method| {
        method.receiver.name == r"Demo\Api::rename"
            && method.declaration.name == r"Demo\Naming::rename"
    }));

    let query = extract(&project.0).unwrap();
    assert_eq!(query.development_files, 0);
    assert!(query.development_gaps.is_empty());
}
