use super::{Project, extract};
use std::fs;
use symgraph_graph::{Locator, RouterSource};

const STOCK: &str = r#"<?php
namespace Symfony\Component\Routing\Generator {
    interface UrlGeneratorInterface {
        public function generate(string $name, array $parameters = [], int $referenceType = 1): string;
    }
}
namespace Symfony\Component\Routing {
    interface RouterInterface extends Generator\UrlGeneratorInterface {}
    class Router implements RouterInterface {
        public function generate(string $name, array $parameters = [], int $referenceType = 1): string { return $name; }
    }
}
namespace Symfony\Bundle\FrameworkBundle\Controller {
    abstract class AbstractController {
        protected function generateUrl(string $route, array $parameters = [], int $referenceType = 1): string { return $route; }
        protected function redirectToRoute(string $route, array $parameters = [], int $status = 302): object { return $this; }
    }
    class ControllerHelper {
        public function generateUrl(string $route, array $parameters = [], int $referenceType = 1): string { return $route; }
        public function redirectToRoute(string $route, array $parameters = [], int $status = 302): object { return $this; }
    }
}
"#;

fn with_stock(source: &str) -> Project {
    let project = Project::new(source);
    fs::write(project.0.join("src/stock.php"), STOCK).unwrap();
    project
}

/// The code of each route reference with its name and the callable around it.
fn references<'a>(
    source: &'a str,
    project: &Project,
) -> Vec<(&'a str, Result<String, &'static str>, String)> {
    let evidence = extract(&project.0).unwrap();
    let mut references: Vec<_> = evidence
        .route_references
        .iter()
        .filter_map(|reference| {
            let Locator::Php {
                path, start, end, ..
            } = &reference.locator
            else {
                panic!("PHP locator required")
            };
            (path == "src/app.php").then(|| {
                (
                    *start,
                    &source[*start as usize..*end as usize],
                    reference.name.clone(),
                    reference.source.name.clone(),
                )
            })
        })
        .collect();
    references.sort();
    references
        .into_iter()
        .map(|(_, text, name, source)| (text, name, source))
        .collect()
}

#[test]
fn route_references_need_a_stock_target_and_one_known_name() {
    let source = r#"<?php
namespace Demo;
use Symfony\Bundle\FrameworkBundle\Controller\{AbstractController, ControllerHelper};
use Symfony\Component\Routing\{Router, RouterInterface};
use Symfony\Component\Routing\Generator\UrlGeneratorInterface;
const GLOBAL_ROUTE = 'global';
final class Routes { const SHOW = 'const'; }
class Report { public function generate(string $name): string { return $name; } }
trait Links { public function generateUrl(string $route, array $parameters = [], int $referenceType = 1): string { return $route; } }
class WithLinks extends AbstractController { use Links; }
class Plain extends AbstractController {
    private const OWN = 'own';
    public function run(string $dynamic, bool $flag): void {
        $this->generateUrl('literal');
        $this->redirectToRoute(self::OWN);
        $this->generateUrl(Routes::SHOW);
        $this->GENERATEURL(parameters: ['a' => 1], route: 'named');
        $local = 'local';
        $this->generateUrl($local . '_suffix');
        $this->generateUrl(Report::class);
        $this->generateUrl($dynamic);
        $this->generateUrl($flag ? 'one' : 'two');
        $this->generateUrl('prefix_' . $dynamic);
        parent::generateUrl('parent_helper');
    }
}
function drive(
    UrlGeneratorInterface $generator, RouterInterface $router, ?RouterInterface $nullable, ControllerHelper $helper,
    Report $report, WithLinks $links, Report|Router $either, RouterInterface|ControllerHelper $both,
    $unknown, array $arguments, object $object,
): void {
    $generator->generate('interface');
    $router->generate(GLOBAL_ROUTE);
    $nullable?->generate('nullsafe');
    $nullable->generate('nullable');
    $helper->redirectToRoute('helper');
    $router->generate('spread', ...$arguments);
    $router->generate(...['name' => 'unpacked']);
    $router->generate(...$arguments);
    $report->generate('unrelated');
    $links->generateUrl('trait_override');
    $either->generate('either');
    $unknown->generate('unknown_receiver');
    $object->redirectToRoute('object_receiver');
    $unknown->render('not_a_route');
    $router->generate(...);
    generate('function');
}
"#;
    let project = with_stock(source);
    let references = references(source, &project);
    let actual: Vec<_> = references
        .iter()
        .map(|(text, name, source)| {
            let name = name.as_deref().map_err(|reason| *reason);
            (*text, name, source.as_str())
        })
        .collect();
    let run = "Demo\\Plain::run";
    let drive = "Demo\\drive";
    assert_eq!(
        actual,
        [
            ("$this->generateUrl('literal')", Ok("literal"), run),
            ("$this->redirectToRoute(self::OWN)", Ok("own"), run),
            ("$this->generateUrl(Routes::SHOW)", Ok("const"), run),
            (
                "$this->GENERATEURL(parameters: ['a' => 1], route: 'named')",
                Ok("named"),
                run
            ),
            (
                "$this->generateUrl($local . '_suffix')",
                Ok("local_suffix"),
                run
            ),
            ("$this->generateUrl(Report::class)", Ok("Demo\\Report"), run),
            (
                "$this->generateUrl($dynamic)",
                Err("route_name_unknown"),
                run
            ),
            (
                "$this->generateUrl($flag ? 'one' : 'two')",
                Err("route_name_unknown"),
                run
            ),
            (
                "$this->generateUrl('prefix_' . $dynamic)",
                Err("route_name_unknown"),
                run
            ),
            (
                "parent::generateUrl('parent_helper')",
                Ok("parent_helper"),
                run
            ),
            ("$generator->generate('interface')", Ok("interface"), drive),
            ("$router->generate(GLOBAL_ROUTE)", Ok("global"), drive),
            ("$nullable?->generate('nullsafe')", Ok("nullsafe"), drive),
            ("$nullable->generate('nullable')", Ok("nullable"), drive),
            ("$helper->redirectToRoute('helper')", Ok("helper"), drive),
            (
                "$router->generate('spread', ...$arguments)",
                Ok("spread"),
                drive
            ),
            (
                "$router->generate(...['name' => 'unpacked'])",
                Ok("unpacked"),
                drive
            ),
            (
                "$router->generate(...$arguments)",
                Err("route_name_unknown"),
                drive
            ),
            (
                "$links->generateUrl('trait_override')",
                Err("route_method_overridden"),
                drive
            ),
            (
                "$either->generate('either')",
                Err("receiver_ambiguous"),
                drive
            ),
            (
                "$unknown->generate('unknown_receiver')",
                Err("receiver_unresolved"),
                drive
            ),
            (
                "$object->redirectToRoute('object_receiver')",
                Err("receiver_unresolved"),
                drive
            ),
        ]
    );
}

#[test]
fn a_reference_names_the_service_of_its_router() {
    let source = |body: &str| {
        format!(
            r#"<?php
namespace Demo;
use Symfony\Bundle\FrameworkBundle\Controller\AbstractController;
use Symfony\Component\Routing\{{Router, RouterInterface}};
final class Plain extends Router {{}}
abstract class Page extends AbstractController {{ public function show(): void {{ $this->generateUrl('helper'); }} }}
{body}
"#
        )
    };
    let own = source(
        r#"class Prefixed extends Router {
    public function generate(string $name, array $parameters = [], int $referenceType = 1): string { return parent::generate('parent', $parameters); }
}
function drive(Prefixed $prefixed, Router|Prefixed $merged, RouterInterface $router, Plain $plain): void {
    $prefixed->generate('overridden');
    $merged->generate('merged');
    $router->generate('interface');
    $plain->generate('plain');
}"#,
    );
    let evidence = extract(&with_stock(&own).0).unwrap();
    let actual: Vec<_> = evidence
        .route_references
        .iter()
        .map(|reference| {
            let name = reference.name.as_deref().map_err(|reason| *reason);
            (name, reference.routers.iter().cloned().collect::<Vec<_>>())
        })
        .collect();
    let service = |name: &str| RouterSource::Service(name.to_owned());
    let interface = service("Symfony\\Component\\Routing\\RouterInterface");
    assert_eq!(
        actual,
        [
            (Ok("helper"), vec![interface.clone(), service("router")]),
            (Ok("parent"), vec![]),
            (Err("route_method_overridden"), vec![]),
            (Ok("merged"), vec![RouterSource::Descendant]),
            (Ok("interface"), vec![interface]),
            (Ok("plain"), vec![]),
        ]
    );
    let stock: Vec<_> = evidence
        .routers
        .stock
        .iter()
        .map(|class| class.name.as_str())
        .collect();
    assert_eq!(
        stock,
        ["Demo\\Plain", "Symfony\\Component\\Routing\\Router"]
    );
    assert!(evidence.routers.has_own);
    assert!(!extract(&with_stock(&source("")).0).unwrap().routers.has_own);
}

#[test]
fn application_gaps_exclude_vendor_sources() {
    let project = Project::new("<?php class Broken {");
    fs::write(
        project.0.join("composer.json"),
        r#"{"autoload":{"psr-4":{"Demo\\":["src/","missing/"]}}}"#,
    )
    .unwrap();
    fs::create_dir_all(project.0.join("vendor/acme/lib")).unwrap();
    fs::write(project.0.join("vendor/acme/lib/bad.php"), "<?php class {").unwrap();
    let evidence = extract(&project.0).unwrap();
    assert_eq!(
        evidence.coverage[0]
            .gaps
            .iter()
            .filter(|gap| gap.reason == "php_parse_error")
            .count(),
        2
    );
    let gaps: Vec<_> = evidence
        .application_gaps
        .iter()
        .map(|gap| {
            let path = match &gap.locator {
                Some(Locator::Php { path, .. }) => Some(path.as_str()),
                _ => None,
            };
            (gap.reason, path)
        })
        .collect();
    assert_eq!(
        gaps,
        [
            ("composer_application_root_unavailable", None),
            ("php_parse_error", Some("src/app.php")),
        ]
    );
}
