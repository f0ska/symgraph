#!/usr/bin/env python3
"""Exercise the installed Symfony fixture through the public CLI."""
import argparse
import json
import shutil
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest

FIXTURE = Path(__file__).resolve().parent / "fixtures" / "symfony"
PROCESS = r"Fixture\Processor::process"
HANDLER = r"Fixture\Listener::onEvent"
EVENT = "event:fixture.named"
SAVE = r"Fixture\Store::save"
MARKER = "SYNTHETIC_PRIVATE_CONSOLE_VALUE"


def names(occurrence):
    return {target["identity"]["name"] for target in occurrence["targets"]}


class Acceptance(unittest.TestCase):
    def run_cli(self, *args, cwd=FIXTURE):
        return subprocess.run([self.binary, *args], cwd=cwd, capture_output=True)

    def query(self, operation, subject, *args):
        runs = [self.run_cli(operation, subject, *args) for _ in range(3)]
        for run in runs:
            self.assertEqual(run.returncode, 0, run.stderr.decode(errors="replace"))
            self.assertEqual(run.stderr, b"")
        self.assertEqual(runs[0].stdout, runs[1].stdout)
        self.assertEqual(runs[0].stdout, runs[2].stdout)
        data = json.loads(runs[0].stdout)
        self.assertEqual(data["query"], operation)
        return data

    def facts(self, operation, subject, relation):
        return [
            fact for fact in self.query(operation, subject)["occurrences"]
            if fact["relation"] == relation
        ]

    def source_text(self, occurrence):
        locator = occurrence["locator"]
        path = FIXTURE / locator["path"]
        return path.read_bytes()[locator["start"]:locator["end"]].decode()

    def test_linked_event_queries(self):
        dispatch, = self.facts("dependencies", PROCESS, "dispatches")
        self.assertEqual(names(dispatch), {"fixture.named"})
        self.assertIn("dispatch", self.source_text(dispatch))
        self.assertEqual(dispatch["producer"], "php")

        listener, closure = sorted(
            self.facts("dependencies", EVENT, "listened_by"),
            key=lambda fact: -fact["details"]["priority"],
        )
        self.assertEqual(names(listener), {HANDLER})
        self.assertEqual(listener["details"]["priority"], 11)
        self.assertEqual(listener["details"]["position"], 0)
        self.assertEqual(listener["locator"]["command"], "debug:event-dispatcher")
        self.assertEqual(listener["locator"]["path"], "/fixture.named/0")
        declaration = listener["targets"][0]["declaration"]
        self.assertEqual(declaration["path"], "src/Listener.php")
        self.assertEqual(self.source_text({"locator": declaration}), "onEvent")
        self.assertEqual(closure["details"]["priority"], -3)
        self.assertEqual(closure["details"]["position"], 1)
        self.assertEqual(closure["locator"]["path"], "/fixture.named/1")
        self.assertEqual(closure["resolution"], "unresolved")
        self.assertEqual(names(closure), set())
        self.assertEqual(self.facts("references", HANDLER, "listened_by"), [listener])
        declaring_method = r"Fixture\BaseListener::onEvent"
        self.assertEqual(self.facts("references", declaring_method, "listened_by"), [listener])
        self.assertEqual(self.query("callers", declaring_method)["total"], 0)
        self.assertEqual(self.query("callers", HANDLER)["total"], 0)

    def test_dispatch_with_inferred_event_name(self):
        dispatch, = self.facts(
            "dependencies", r"Fixture\Processor::processByClass", "dispatches"
        )
        self.assertEqual(names(dispatch), {r"Fixture\Event"})

    def test_output_modes(self):
        default = self.run_cli("callers", HANDLER)
        self.assertEqual(default.returncode, 0, default.stderr)
        self.assertEqual(default.stderr, b"")
        answer = json.loads(default.stdout)
        self.assertEqual(answer["total"], 0)
        self.assertEqual(answer["unresolved_count"], 0)
        self.assertLessEqual(
            set(answer),
            {"query", "subject", "occurrences", "incomplete_sources",
             "total", "unresolved_count", "truncated"},
        )

        opted_in = self.run_cli("--diagnostics", "callers", HANDLER)
        self.assertEqual(opted_in.returncode, 0, opted_in.stderr)
        self.assertEqual(opted_in.stdout, default.stdout)
        lines = opted_in.stderr.decode().splitlines()
        diagnostics = json.loads(next(line.removeprefix("diagnostics ") for line in lines
                                      if line.startswith("diagnostics ")))
        self.assertEqual(diagnostics["environment"], "dev")
        self.assertIn("src", diagnostics["covered_roots"])
        coverage = diagnostics["coverage"]
        self.assertEqual({source["producer"] for source in coverage},
                         {"php", "container", "event_dispatcher"})
        for source in coverage:
            self.assertTrue(source["counts"])
            self.assertEqual(len(source["gaps"]), min(50, source["gap_count"]))
        self.assertEqual({line.split()[1] for line in lines if line.startswith("timing ")},
                         {"php", "console", "graph", "query", "total"})

    def test_unresolved_method_does_not_limit_named_function_callers(self):
        result = self.run_cli("callers", r"Fixture\helper")
        self.assertEqual(result.returncode, 0, result.stderr)
        answer = json.loads(result.stdout)
        self.assertEqual(answer["total"], 1)
        self.assertNotIn("incomplete_sources", answer)

    def test_invalid_diagnostics_flags(self):
        for flags, diagnostic in [
            (("--diagnostics=true",), "unknown option"),
            (("--diagnostics", "--diagnostics"), "duplicate --diagnostics"),
        ]:
            self.expect_failure(self.run_cli("callers", HANDLER, *flags), diagnostic)

    def test_calls_and_limit(self):
        callers = self.query("callers", SAVE)
        self.assertEqual(callers["total"], 2)
        first, second = callers["occurrences"]
        self.assertNotEqual(first["locator"], second["locator"])
        for call in (first, second):
            self.assertEqual(call["relation"], "calls")
            self.assertEqual(call["source"]["name"], PROCESS)
            self.assertIn("save", self.source_text(call))
            self.assertNotIn("details", call)
        limited = self.query("callers", SAVE, "--limit", "1")
        self.assertEqual(limited["total"], 2)
        self.assertEqual(limited["occurrences"], [first])
        self.assertTrue(limited["truncated"])

    def test_type_resolution(self):
        calls = self.facts("dependencies", r"Fixture\probe", "calls")
        by_expression = {}
        for call in calls:
            locator = call["locator"]
            source = (FIXTURE / locator["path"]).read_bytes()
            start = source.rfind(b"\n", 0, locator["start"]) + 1
            end = source.index(b"\n", locator["start"])
            by_expression.setdefault(source[start:end].decode().strip(), []).append(call)

        interface, = by_expression["$contract->run();"]
        self.assertEqual(
            {
                (r"Fixture\Operation::run", "declared", "resolved"),
                (r"Fixture\Base::run", "candidate", "possible"),
                (r"Fixture\Alternate::run", "candidate", "possible"),
            },
            {(target["identity"]["name"], target["role"], target["resolution"])
             for target in interface["targets"]},
        )
        inherited, = by_expression["$inherited->run();"]
        self.assertIn(r"Fixture\Base::run", names(inherited))
        union, = by_expression["$union->run();"]
        self.assertEqual(names(union), {r"Fixture\Base::run", r"Fixture\Alternate::run"})
        self.assertTrue(all(target["resolution"] == "possible" for target in union["targets"]))
        dynamic, = by_expression["$union->$selector();"]
        self.assertEqual(dynamic["resolution"], "unresolved")
        self.assertEqual(names(dynamic), set())
        self.assertTrue(any(r"Fixture\Base::run" in names(call)
                            for call in by_expression["$box->get()->run();"]))
        self.assertIn(r"Fixture\helper", names(by_expression["helper();"][0]))
        self.assertIn(r"Fixture\Listener::getSubscribedEvents",
                      names(by_expression["Listener::getSubscribedEvents();"][0]))

    def test_services(self):
        for service in (".fixture.store", ".fixture.store.second", "fixture.visible_store"):
            binding, = self.facts("dependencies", f"service:{service}", "instance_of")
            self.assertEqual(names(binding), {r"Fixture\Store"})
            command = "debug:container"
            if service.startswith("."):
                command += " --show-hidden"
            self.assertEqual(binding["locator"]["command"], command)
        self.assertNotIn("incomplete_sources", self.query("dependencies", "service:.fixture.store.alias"))
        alias, = self.facts("dependencies", "service:.fixture.store.alias", "aliases")
        self.assertEqual(names(alias), {".fixture.store"})
        self.assertEqual(self.facts("dependencies", "service:.fixture.store", "aliases"), [])
        injection, = self.facts("dependencies", "service:.fixture.processor", "injects")
        self.assertEqual(names(injection), {".fixture.store"})
        self.assertEqual(
            injection["locator"]["path"],
            "/definitions/.fixture.processor/arguments/0/nested/store",
        )

    def expect_failure(self, run, diagnostic):
        self.assertNotEqual(run.returncode, 0)
        self.assertEqual(run.stdout, b"")
        self.assertNotIn(MARKER.encode(), run.stderr)
        self.assertIn(diagnostic.encode(), run.stderr.lower())

    def test_unknown_subject(self):
        for mode in ((), ("--diagnostics",)):
            self.expect_failure(self.run_cli(*mode, "references", r"Fixture\MissingSubject"), "unknown")

    def test_console_source_failures(self):
        sources = (
            ("debug:container", False),
            ("debug:container", True),
            ("debug:event-dispatcher", False),
        )
        for command, hidden in sources:
            php_flag = "true" if hidden else "false"
            for status, payload in ((7, MARKER), (0, MARKER), (0, json.dumps([MARKER]))):
                with (
                    self.subTest(command=command, hidden=hidden, status=status, payload=payload),
                    TemporaryDirectory() as directory,
                ):
                    root = Path(directory)
                    shutil.copytree(FIXTURE / "src", root / "src")
                    shutil.copyfile(FIXTURE / "composer.json", root / "composer.json")
                    (root / "bin").mkdir()
                    (root / "bin" / "original").symlink_to(FIXTURE / "bin" / "console")
                    (root / "bin" / "console").write_text(
                        "<?php\n"
                        f"if ($argv[1] === '{command}' && in_array('--show-hidden', $argv, true) === {php_flag}) {{\n"
                        f"    fwrite(STDERR, '{MARKER}');\n"
                        f"    echo '{payload}';\n"
                        f"    exit({status});\n"
                        "}\n"
                        "require __DIR__.'/original';\n"
                    )
                    for mode in ((), ("--diagnostics",)):
                        run = self.run_cli(*mode, "dependencies", PROCESS, cwd=root)
                        self.expect_failure(run, command)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=lambda value: Path(value).resolve())
    Acceptance.binary = parser.parse_args().binary
    unittest.main(argv=[__file__])
