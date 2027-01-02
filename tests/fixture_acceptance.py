#!/usr/bin/env python3
"""Exercise the installed Symfony fixture through the public CLI."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import fcntl
import json
import os
import shlex
import shutil
import signal
import socket
import stat
import struct
from pathlib import Path
import subprocess
import sys
import time
from tempfile import TemporaryDirectory
import unittest

FIXTURE = Path(__file__).resolve().parent / "fixtures" / "symfony"
PROCESS = r"Fixture\Processor::process"
HANDLER = r"Fixture\Listener::onEvent"
EVENT = "event:fixture.named"
DROPPED = r"Fixture\DroppedEvent"
DROPPED_REFERENCE = ("references", r"Fixture\EventClassListener::getSubscribedEvents")
SAVE = r"Fixture\Store::save"
MARKER = "SYNTHETIC_PRIVATE_CONSOLE_VALUE"

# Every started process inherits this: a `self-update` build then sends no request and adds no notice.
os.environ["SYMGRAPH_NO_UPDATE_CHECK"] = "1"
# Git finds no tree for the fixture itself, so every command on it runs in its own process.
os.environ["GIT_CEILING_DIRECTORIES"] = str(FIXTURE.parent)


def names(occurrence):
    return {target["identity"]["name"] for target in occurrence["targets"]}


class Acceptance(unittest.TestCase):
    def run_cli(self, *args, cwd=FIXTURE):
        return subprocess.run([self.binary, "--standalone", "--json", *args], cwd=cwd, capture_output=True)

    def analyze(self, *args, cwd=FIXTURE):
        return subprocess.run([self.binary, "analyze", "--json", *args], cwd=cwd, capture_output=True)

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

    def text(self, *args):
        run = subprocess.run([self.binary, *args], cwd=FIXTURE, capture_output=True)
        self.assertEqual((run.returncode, run.stderr), (0, b""))
        return run.stdout.decode()

    def test_php_suggestions_show_the_first_call_from_another_source(self):
        with TemporaryDirectory() as directory:
            root = Path(directory) / "fixture"
            shutil.copytree(FIXTURE, root, symlinks=True, ignore=shutil.ignore_patterns("var"))
            # The first calls from another source are at results 50 and 51 respectively.
            (root / "src/HintPages.php").write_text(
                "<?php namespace Fixture; final class HintPages {\n"
                "static function a(int $depth): int { if ($depth > 0) {\n"
                + "self::a($depth - 1);\n" * 49
                + "} return \\MissingHintClass::VALUE; }\n"
                "static function b(int $depth): int { if ($depth > 0) {\n"
                + "self::b($depth - 1);\n" * 50
                + "} return self::required(); }\n"
                "static function required(int $value): int { return $value; }\n"
                "static function z(): void { self::a(1); self::b(1); } }\n"
            )
            report = self.analyze(cwd=root)
            self.assertEqual(report.returncode, 0, report.stderr)
            edited = json.loads(report.stdout)
            answers = {}
            commands = {}
            for entry in edited["suggestions"]:
                words = shlex.split(entry["command"])
                commands[entry["reason"]] = words
                replay = subprocess.run(words + ["--json"], cwd=root, capture_output=True)
                self.assertEqual(replay.returncode, 0, replay.stderr)
                answers[entry["reason"]] = json.loads(replay.stdout)
            self.assertNotIn("--offset", commands["non-existent-class-like"])
            offset = commands["too-few-arguments"].index("--offset")
            self.assertEqual(commands["too-few-arguments"][offset + 1], "50")
            for reason, method, total, page_size in (
                ("non-existent-class-like", "a", 50, 50),
                ("too-few-arguments", "b", 51, 1),
            ):
                answer = answers[reason]
                self.assertEqual(answer["subject"]["name"], rf"Fixture\HintPages::{method}")
                self.assertEqual(answer["total"], total)
                self.assertEqual(len(answer["occurrences"]), page_size)
                caller = answer["occurrences"][-1]
                self.assertEqual((caller["relation"], caller["source"]["name"]),
                                 ("calls", r"Fixture\HintPages::z"))

    def test_text_is_the_default_output(self):
        self.assertEqual(self.text("--standalone", "usages", HANDLER, "--limit", "3"), r"""
usages Fixture\Listener::onEvent (src/Listener.php:9): 8 total (2 listened_by, 6 dispatches)
showing 1-3, next page: --offset 3
incomplete sources, matches can be missing: php (calls, dispatches)

listened_by:
debug:event-dispatcher /fixture.named/0: event:fixture.named listened_by Fixture\Listener::onEvent; priority=11, position=0
debug:event-dispatcher --dispatcher=fixture.separate_dispatcher /fixture.named/0: event:fixture.named on dispatcher fixture.separate_dispatcher listened_by Fixture\Listener::onEvent; priority=37, position=0

dispatches:
src/Processor.php:16: Fixture\Processor::process dispatches event:fixture.named [possible]
"""[1:])
        self.assertIn(
            "\n\ndispatches:\nsrc/Processor.php:27: Fixture\\Processor::processThroughWrapper dispatches "
            "event:fixture.named [possible]; via Fixture\\Processor::dispatchNamed at src/Processor.php:35\n",
            self.text("--standalone", "usages", HANDLER, "--limit", "1", "--offset", "3"))
        event = self.text("--standalone", "usages", EVENT).splitlines()
        self.assertEqual(event[0], "usages event:fixture.named: 6 total (2 listened_by, 4 dispatches), 1 unresolved")
        self.assertIn(
            "debug:event-dispatcher /fixture.named/1: event:fixture.named listened_by [unresolved]; "
            "priority=-3, position=1, callable_type=closure", event)
        report = self.text("analyze").splitlines()
        heading, run_id = report[0].rsplit(" [run ", 1)
        self.assertRegex(run_id, r"^[1-9][0-9]*\]$")
        report[0] = heading
        self.assertEqual(report[:2], [
            "9 confirmed, 11 possible, 0 deprecated (dev environment, PHP 8.6.0)",
            "routes: complete, 12 examined, undecided: 2 route_name_unknown",
        ])
        hint, command = report[8].split(", run: ", 1)
        self.assertEqual(hint, "hint: event_classes/event_class_not_constructed, more about 1 event class")
        self.assertEqual(shlex.split(command), [str(self.binary), "usages", DROPPED])
        self.assertEqual(report[9:11], ["", r"src/Links.php:23: confirmed routes/route_not_loaded in Fixture\Links::broken: route fixture.missing"])
        self.assertEqual(report[30:], [
            "",
            "vendor/symfony/twig-bridge/Resources/views/Email/default/notification/body.txt.twig:1: undecided "
            "templates/vendor_template_overridden: templates/email/default/notification/body.txt.twig",
            "src/Pages.php:38: undecided templates/template_name_dynamic: templates/mail/order.html.twig",
            "src/Pages.php:38: undecided templates/template_name_dynamic: templates/mail/refund-short.html.twig",
            "src/Pages.php:23: undecided templates/template_name_dynamic: templates/pages/closed.html.twig",
        ])
        self.assertIn(
            "templates/links.html.twig:6: confirmed routes/route_not_loaded: route fixture.gone; "
            "template possibly unused", report)
        # The query leaves out the possible implementations, and the call to the interface is certain.
        interface = self.text("--standalone", "usages", r"Fixture\Operation::run")
        self.assertIn(r" calls Fixture\Operation::run [other targets possible]", interface)
        self.assertNotIn("[possible]", interface)

    def test_closed_output_is_not_a_failure(self):
        for arguments in (("analyze",), ("--help",)):
            with self.subTest(arguments=arguments):
                reader, writer = os.pipe()
                os.close(reader)
                run = subprocess.run([self.binary, *arguments], cwd=FIXTURE, stdout=writer,
                                     stderr=subprocess.PIPE)
                os.close(writer)
                self.assertEqual((run.returncode, run.stderr), (0, b""))

    def test_linked_messenger_queries(self):
        message = r"message:Fixture\Job"
        incoming = self.facts("usages", message, "dispatches_message")
        self.assertCountEqual(
            [fact["details"]["bus"] for fact in incoming], ["command.bus", "command.bus", "query.bus"],
        )
        self.assertEqual(self.facts("usages", r"message:Fixture\JobMessage", "dispatches_message"), incoming)
        dispatches = {fact["details"]["bus"]: fact for fact in incoming
                      if "dispatch_path" not in fact["details"]}
        wrapper, = [fact for fact in incoming if "dispatch_path" in fact["details"]]
        self.assertEqual(self.source_text(wrapper), "$this->dispatchCommand(message: new Job())")
        paths = {path["stamps"]["received"]["present"]: path for path in wrapper["details"]["dispatch_path"]}
        self.assertEqual(set(paths), {"async", "override_only"})
        path = paths["async"]
        self.assertEqual(path["wrapper"]["name"], r"Fixture\Publisher::dispatchCommand")
        self.assertEqual(
            self.source_text({"locator": path["dispatch"]}),
            "$this->commandBus->dispatch($copy, [new ReceivedStamp('async')])",
        )
        self.assertEqual(path["sending"], "skip_received")
        self.assertEqual(
            dispatches["query.bus"]["details"]["sending"],
            {"override_candidates": [
                {"transport": "override_only", "configured_service": "messenger.transport.override_only"},
            ]},
        )
        self.assertEqual(
            self.facts("dependencies", r"Fixture\Publisher::throughCommand", "dispatches_message"),
            [],
        )
        route, = self.facts("usages", message, "routed_to")
        self.assertEqual(names(route), {"messenger.transport.async"})
        self.assertEqual(route["details"]["transport"], "async")
        self.assertEqual(
            self.facts("usages", "service:messenger.transport.async", "routed_to"),
            [route],
        )

        registrations = self.facts("usages", message, "handled_by")
        self.assertEqual(len(registrations), 2)
        for bus, action, expression, handler, file, options in (
            (
                "command.bus", "command", "$this->commandBus->dispatch(new Job())",
                r"Fixture\JobHandler::run", "src/JobHandler.php",
                {"handler_service": "fixture.handler", "priority": 7, "from_transport": "async"},
            ),
            (
                "query.bus", "query",
                "$this->queryBus->dispatch(message: new Job(), stamps: [new TransportNamesStamp('override_only')])",
                r"Fixture\AutoHandler::__invoke", "src/AutoHandler.php",
                {"handler_service": r"Fixture\AutoHandler", "priority": 0},
            ),
        ):
            with self.subTest(bus=bus):
                publisher = rf"Fixture\Publisher::{action}"
                dispatch, = self.facts("dependencies", publisher, "dispatches_message")
                self.assertEqual(dispatches[bus], dispatch)
                self.assertEqual(names(dispatch), {r"Fixture\Job"})
                self.assertEqual(self.source_text(dispatch), expression)

                registration, = [fact for fact in registrations if names(fact) == {handler}]
                self.assertEqual(registration["details"], dict(options, bus=bus, position=0))
                locator = registration["locator"]
                self.assertEqual(locator["command"], "debug:container")
                self.assertEqual(
                    locator["path"],
                    rf"/definitions/console.command.messenger_debug/arguments/0/{bus}/Fixture\Job/0",
                )
                self.assertEqual(registration["targets"][0]["declaration"]["path"], file)
                self.assertEqual(self.facts("usages", handler, "handled_by"), [registration])

                usages = self.query("usages", handler)
                matched_wrapper = dict(wrapper, details=dict(wrapper["details"], dispatch_path=[path]))
                expected = [dispatch, matched_wrapper] if bus == "command.bus" else [dispatch]
                self.assertEqual(usages["relations"], [
                    {"relation": "handled_by", "count": 1},
                    {"relation": "dispatches_message", "count": len(expected)},
                ])
                self.assertEqual(usages["occurrences"][0], registration)
                self.assertCountEqual(usages["occurrences"][1:], expected)
                if bus == "command.bus":
                    page = self.query("usages", handler, "--limit", "1", "--offset", "2")
                    self.assertEqual(page, dict(usages, occurrences=usages["occurrences"][2:]))

    def test_linked_event_queries(self):
        dispatch, = self.facts("dependencies", PROCESS, "dispatches")
        self.assertEqual(names(dispatch), {"fixture.named"})
        self.assertIn("dispatch", self.source_text(dispatch))
        self.assertEqual(dispatch["producer"], "php")

        listener, closure = sorted(
            self.facts("usages", EVENT, "listened_by"),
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
        self.assertEqual(closure["details"]["callable_type"], "closure")
        self.assertEqual(closure["details"]["priority"], -3)
        self.assertEqual(closure["details"]["position"], 1)
        self.assertEqual(closure["locator"]["path"], "/fixture.named/1")
        self.assertEqual(closure["resolution"], "unresolved")
        self.assertEqual(names(closure), set())
        registrations = self.facts("usages", HANDLER, "listened_by")
        default_listener, separate_listener = registrations
        self.assertEqual(default_listener, listener)
        separate_id = {"kind": "event", "name": "fixture.named", "dispatcher": "fixture.separate_dispatcher"}
        self.assertEqual(separate_listener["source"], separate_id)
        self.assertEqual(separate_listener["details"]["priority"], 37)
        self.assertEqual(separate_listener["locator"]["command"],
                         "debug:event-dispatcher --dispatcher=fixture.separate_dispatcher")
        dispatches = self.facts("usages", "event:" + listener["source"]["name"], "dispatches")
        direct, indirect = [fact for fact in dispatches if fact["source"]["name"].startswith(r"Fixture\Processor::")]
        self.assertEqual(self.source_text(direct), "$dispatcher->dispatch(new Event(), 'fixture.named')")
        self.assertEqual(self.source_text(indirect), "$this->dispatchNamed('named', $dispatcher)")
        self.assertEqual(indirect["resolution"], "possible")
        path, = indirect["details"]["dispatch_path"]
        self.assertEqual(path["wrapper"]["name"], r"Fixture\Processor::dispatchNamed")
        self.assertEqual(self.source_text({"locator": path["dispatch"]}),
                         "$dispatcher->dispatch($event, $event->key())")

        wired = self.facts("dependencies", r"Fixture\WiredDispatch::direct", "dispatches")
        self.assertCountEqual(
            [(fact["targets"][0]["identity"]["name"], fact["details"]["dispatcher"]) for fact in wired],
            [("fixture.named", "event_dispatcher"), ("fixture.named", "fixture.separate_dispatcher"),
             ("fixture.separate", "fixture.separate_dispatcher")],
        )
        default, = [fact for fact in wired if fact["details"]["dispatcher"] == "event_dispatcher"]
        wrapped, = [fact for fact in dispatches if fact["source"]["name"] == r"Fixture\WiredDispatch::throughWrapper"]
        path, = wrapped["details"]["dispatch_path"]
        self.assertEqual(path["dispatcher"], "event_dispatcher")
        self.assertEqual(self.source_text({"locator": path["dispatch"]}),
                         "$this->default->dispatch($event, $event->key())")
        self.assertCountEqual(dispatches, [direct, indirect, default, wrapped])
        self.assertEqual(self.facts("dependencies", r"Fixture\WiredDispatch::throughWrapper", "dispatches"), [])
        self.expect_failure(self.run_cli("usages", "event:fixture.separate"), "unknown")
        conflict, = self.facts("dependencies", r"Fixture\ConflictingDispatch::dispatch", "dispatches")
        self.assertNotIn("dispatcher", conflict.get("details", {}))
        declaring_method = r"Fixture\BaseListener::onEvent"
        self.assertEqual(self.facts("usages", declaring_method, "listened_by"), registrations)
        for callable_name in (HANDLER, declaring_method):
            with self.subTest(callable_name=callable_name):
                result = self.query("usages", callable_name)
                self.assertEqual(result["subject"]["name"], callable_name)
                self.assertEqual(result["relations"], [
                    {"relation": "listened_by", "count": 2}, {"relation": "dispatches", "count": 6},
                ])
                self.assertEqual(result["occurrences"][:2], registrations)
                joined = result["occurrences"][2:]
                separate = [fact for fact in joined if fact["targets"][0]["identity"] == separate_id]
                separate_direct, separate_wrapper = separate
                self.assertEqual(separate_direct["source"]["name"], r"Fixture\WiredDispatch::direct")
                self.assertEqual(separate_wrapper["source"]["name"], r"Fixture\WiredDispatch::throughWrapper")
                path, = separate_wrapper["details"]["dispatch_path"]
                self.assertEqual(path["dispatcher"], separate_id["dispatcher"])
                self.assertCountEqual(joined, [*dispatches, *separate])

    def test_explicit_default_dispatcher_selection(self):
        environment = dict(os.environ, FIXTURE_OVERRIDE_DISPATCHER="1")
        implicit = subprocess.run(
            ["php", "bin/console", "debug:event-dispatcher", "--env=dev", "--format=json",
             "--no-interaction", "--no-ansi"],
            cwd=FIXTURE, env=environment, check=True, capture_output=True,
        )
        self.assertEqual([row["priority"] for row in json.loads(implicit.stdout)["fixture.named"]], [37])
        result = subprocess.run(
            [self.binary, "--standalone", "--json", "usages", EVENT],
            cwd=FIXTURE, env=environment, check=True, capture_output=True,
        )
        listeners = [fact for fact in json.loads(result.stdout)["occurrences"]
                     if fact["relation"] == "listened_by"]
        self.assertCountEqual([names(fact) for fact in listeners], [{HANDLER}, set()])

    def test_dispatch_with_inferred_event_name(self):
        dispatch, = self.facts(
            "dependencies", r"Fixture\Processor::processByClass", "dispatches"
        )
        self.assertEqual(names(dispatch), {r"Fixture\Event"})

    def test_output_modes(self):
        default = self.run_cli("usages", HANDLER)
        self.assertEqual(default.returncode, 0, default.stderr)
        self.assertEqual(default.stderr, b"")
        answer = json.loads(default.stdout)
        self.assertEqual(answer["total"], 8)
        self.assertEqual(answer["unresolved_count"], 0)
        self.assertLessEqual(
            set(answer),
            {"query", "subject", "relations", "occurrences", "incomplete_sources",
             "total", "unresolved_count", "truncated"},
        )

        opted_in = self.run_cli("--diagnostics", "usages", HANDLER)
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
                         {"console", "routes", "twig", "php", "graph", "query", "total"})

    def test_unresolved_method_does_not_limit_named_function_callers(self):
        result = self.run_cli("usages", r"Fixture\helper")
        self.assertEqual(result.returncode, 0, result.stderr)
        answer = json.loads(result.stdout)
        self.assertEqual(answer["total"], 1)
        self.assertNotIn("incomplete_sources", answer)

    def test_invalid_diagnostics_flags(self):
        for flags, diagnostic in [
            (("--diagnostics=true",), "unknown option"),
            (("--diagnostics", "--diagnostics"), "duplicate --diagnostics"),
        ]:
            self.expect_failure(self.run_cli("usages", HANDLER, *flags), diagnostic)

    def test_invalid_offset_flags(self):
        for arguments, diagnostic in [
            (("usages", HANDLER, "--offset"), "missing --offset value"),
            (("usages", HANDLER, "--offset="), "nonnegative integer"),
            (("usages", EVENT, "--offset", "-1"), "nonnegative integer"),
            (("usages", SAVE, "--offset=text"), "nonnegative integer"),
            (("usages", SAVE, "--offset=" + "9" * 100), "nonnegative integer"),
            (("usages", SAVE, "--offset=0", "--offset", "1"), "duplicate --offset"),
            (("rebuild", "--offset=0"), "control commands do not accept query options"),
            (("daemon", "stop", "--offset", "0"), "control commands do not accept query options"),
        ]:
            with self.subTest(arguments=arguments), TemporaryDirectory() as directory:
                run = subprocess.run([self.binary, *arguments], cwd=directory, capture_output=True)
                self.expect_failure(run, diagnostic)

    def test_calls_and_pagination(self):
        usages = self.query("usages", SAVE)
        self.assertEqual(usages["relations"], [
            {"relation": "calls", "count": 2}, {"relation": "references", "count": 1},
        ])
        self.assertEqual(usages["total"], 3)
        first, second, reference = usages["occurrences"]
        self.assertEqual(
            [(usage["locator"]["path"], usage["locator"]["line"]) for usage in (first, second, reference)],
            [("src/Processor.php", 13), ("src/Processor.php", 14), ("src/Processor.php", 15)],
        )
        for call in (first, second):
            self.assertEqual(call["relation"], "calls")
            self.assertEqual(call["source"]["name"], PROCESS)
            self.assertIn("save", self.source_text(call))
            self.assertNotIn("details", call)
        self.assertEqual(self.query("usages", SAVE, "--offset=0"), usages)
        for offset, usage in enumerate(usages["occurrences"]):
            self.assertEqual(
                self.query("usages", SAVE, "--limit=1", f"--offset={offset}"),
                dict(usages, occurrences=[usage], truncated=offset < 2),
            )
        self.assertEqual(
            self.query("usages", SAVE, "--offset", "3"), dict(usages, occurrences=[])
        )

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

    def test_constructor_wiring_support(self):
        declaration = r"Fixture\Operation::run"
        wired = r"Fixture\Base::run"
        alternate = r"Fixture\Alternate::run"
        owner = r"Fixture\WiredOperation::invoke"
        calls = self.facts("dependencies", owner, "calls")
        self.assertEqual(len(calls), 2)
        for call in calls:
            self.assertEqual(
                {
                    (declaration, "declared", "resolved", None),
                    (wired, "candidate", "possible", True),
                    (alternate, "candidate", "possible", None),
                },
                {(target["identity"]["name"], target["role"], target["resolution"],
                  target.get("di_supported")) for target in call["targets"]},
            )

        for name in (declaration, wired, alternate):
            results = self.facts("usages", name, "calls")
            matched = [call for call in results if call["source"]["name"] == owner]
            self.assertEqual(len(matched), 2)
            for call in matched:
                target, = call["targets"]
                self.assertEqual(target.get("di_supported"), True if name == wired else None)

        for owner in (r"Fixture\ConflictingOperation::invoke",
                      r"Fixture\ConfiguredOperation::invoke",
                      r"Fixture\InlineOperation::invoke"):
            with self.subTest(owner=owner):
                call, = self.facts("dependencies", owner, "calls")
                self.assertEqual(names(call), {declaration, wired, alternate})
                self.assertTrue(all("di_supported" not in target for target in call["targets"]))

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
        self.assertIn(injection, self.facts("usages", "service:.fixture.store", "injects"))

        creation, = self.facts("dependencies", "service:fixture.factory_product", "created_by")
        self.assertEqual(names(creation), {".fixture.store"})
        self.assertEqual(creation["source"]["name"], "fixture.factory_product")
        self.assertEqual(creation["resolution"], "resolved")
        self.assertEqual(creation["producer"], "container")
        self.assertEqual(creation["details"], {"factory_method": "create"})
        self.assertEqual(creation["locator"]["command"], "debug:container")
        self.assertEqual(creation["locator"]["path"], "/definitions/fixture.factory_product/factory_service")
        self.assertEqual(self.facts("usages", "service:.fixture.store", "created_by"), [creation])

        configured = (
            ("cache.system", "created_by", "factory_class", "method",
             r"Symfony\Component\Cache\Adapter\AbstractAdapter::createSystemCache",
             {"factory_class": r"Symfony\Component\Cache\Adapter\AbstractAdapter",
              "factory_method": "createSystemCache"}),
            ("messenger.transport.native_php_serializer", "created_by", "factory_function",
             "function", "current", {"factory_function": "current"}),
            (".fixture.configured_second", "configured_call", "calls/0", "method",
             r"Fixture\ConfiguredOperation::configure", {"method": "configure", "position": 0}),
        )
        for service, relation, path, kind, target, details in configured:
            with self.subTest(service=service):
                fact, = self.facts("dependencies", f"service:{service}", relation)
                self.assertEqual(fact["source"]["name"], service)
                self.assertEqual(fact["resolution"], "resolved")
                self.assertEqual(fact["producer"], "container")
                self.assertEqual(fact["details"], details)
                self.assertEqual(fact["targets"][0]["identity"], {"kind": kind, "name": target})
                self.assertEqual(fact["locator"], {
                    "kind": "console",
                    "command": "debug:container --show-hidden" if service.startswith(".")
                    else "debug:container",
                    "path": f"/definitions/{service}/{path}",
                })
                self.assertIn(fact, self.facts("usages", target, relation))
                self.assertTrue(all(row["producer"] == "php" for row in self.facts("usages", target, "calls")))

    def expect_failure(self, run, diagnostic):
        self.assertNotEqual(run.returncode, 0)
        self.assertEqual(run.stdout, b"")
        self.assertNotIn(MARKER.encode(), run.stderr)
        self.assertIn(diagnostic.encode(), run.stderr.lower())

    def test_unknown_subject(self):
        for mode in ((), ("--diagnostics",)):
            self.expect_failure(self.run_cli(*mode, "usages", r"Fixture\MissingSubject"), "unknown")

    def write_failing_source(self, root, command, condition, status, payload):
        shutil.copytree(FIXTURE / "src", root / "src")
        shutil.copyfile(FIXTURE / "composer.json", root / "composer.json")
        (root / "bin").mkdir()
        (root / "bin" / "original").symlink_to(FIXTURE / "bin" / "console")
        (root / "bin" / "console").write_text(
            "<?php\n"
            f"if ($argv[1] === '{command}'{condition}) {{\n"
            f"    fwrite(STDERR, '{MARKER}');\n"
            f"    echo '{payload}';\n"
            f"    exit({status});\n"
            "}\n"
            "require __DIR__.'/original';\n"
        )

    def test_console_source_failures(self):
        sources = (
            ("debug:container", (), ("--show-hidden",)),
            ("debug:container", ("--show-hidden",), ()),
            ("debug:event-dispatcher", ("--dispatcher=event_dispatcher",), ("--dispatcher=fixture.separate_dispatcher",)),
            ("debug:event-dispatcher", ("--dispatcher=fixture.separate_dispatcher",), ()),
        )
        for command, required, forbidden in sources:
            condition = "".join(f" && in_array('{flag}', $argv, true)" for flag in required)
            condition += "".join(f" && !in_array('{flag}', $argv, true)" for flag in forbidden)
            for status, payload in ((7, MARKER), (0, MARKER), (0, json.dumps([MARKER]))):
                with (
                    self.subTest(command=command, required=required, status=status, payload=payload),
                    TemporaryDirectory() as directory,
                ):
                    root = Path(directory)
                    self.write_failing_source(root, command, condition, status, payload)
                    for mode in ((), ("--diagnostics",)):
                        run = self.run_cli(*mode, "dependencies", PROCESS, cwd=root)
                        self.expect_failure(run, command)
                        if status:
                            self.assertIn(f"exit status {status}".encode(), run.stderr)
                    self.expect_failure(self.analyze("--diagnostics", cwd=root), command)

    def test_analyze_routes(self):
        run = self.analyze()
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(run.stderr, b"")
        report = json.loads(run.stdout)
        run_id = report.pop("run_id")
        self.assertGreater(run_id, 0)
        self.assertEqual(set(report), {"environment", "php_version", "findings", "total", "checks",
                                       "undecided_templates", "suggestions"})
        hint, = report["suggestions"]
        command = shlex.split(hint["command"])
        self.assertEqual(hint, {"check": "event_classes", "reason": "event_class_not_constructed",
                                "count": 1, "command": hint["command"]})
        self.assertEqual(command, [str(self.binary), "usages", DROPPED])
        replay = subprocess.run(command + ["--json"], cwd=FIXTURE, capture_output=True)
        self.assertEqual((replay.returncode, replay.stderr), (0, b""))
        answer = json.loads(replay.stdout)
        self.assertEqual((answer["subject"]["kind"], answer["subject"]["name"]), ("class", DROPPED))
        self.assertIn(DROPPED_REFERENCE,
                      [(entry["relation"], entry["source"]["name"]) for entry in answer["occurrences"]])
        self.assertEqual(report["environment"], "dev")
        self.assertEqual(report["total"], {"confirmed": 9, "possible": 11, "deprecated": 0})
        findings = [finding for finding in report["findings"] if finding["check"] == "routes"]
        php, twig = findings[:2], findings[2:]
        self.assertEqual(
            [(finding["subject"], self.source_text(finding)) for finding in php],
            [({"kind": "route", "name": "fixture.missing"}, "$this->redirectToRoute('fixture.missing')"),
             ({"kind": "route", "name": "fixture.plain"}, "$urls->generate('fixture.plain')")],
        )
        for finding in php:
            self.assertEqual(
                (finding["check"], finding["reason"], finding["level"], finding["source"]),
                ("routes", "route_not_loaded", "confirmed",
                 {"kind": "method", "name": r"Fixture\Links::broken"}),
            )
            self.assertNotIn("doubt", finding)
        # The loader reads shared/menu.html.twig through two roots.
        self.assertEqual(twig, [{
            "check": "routes", "reason": "route_not_loaded", "level": "confirmed",
            "subject": {"kind": "route", "name": name},
            "source": {"kind": "file", "name": path},
            "locator": {"kind": "twig", "path": path, "line": line},
        } | mark for name, path, line, mark in (
            ("fixture.gone", "templates/links.html.twig", 6, {"template_possibly_unused": True}),
            ("fixture.shared", "templates/shared/menu.html.twig", 1, {}),
        )])
        self.assertEqual(report["checks"], [{
            "check": "routes", "status": "complete", "examined": 12,
            "undecided": [{"reason": "route_name_unknown", "count": 2}],
        }, {
            "check": "workflows", "status": "complete", "examined": 8,
            "undecided": [{"reason": "workflow_event_type_unknown", "count": 1}],
        }, {
            "check": "event_classes", "status": "complete", "examined": 3,
            "undecided": [{"reason": "event_class_unknown", "count": 10}],
        }, {
            "check": "deprecations", "status": "complete", "examined": 18, "undecided": [],
        }, {
            "check": "entity_nullability", "status": "complete", "examined": 0, "undecided": [],
        }, {
            "check": "certain_errors", "status": "complete", "examined": 18, "undecided": [],
        }, {
            "check": "templates", "status": "complete", "examined": 17,
            "undecided": [{"reason": "template_name_dynamic", "count": 3},
                          {"reason": "template_name_unknown", "count": 1},
                          {"reason": "vendor_template_overridden", "count": 1}],
        }])

        diagnosed = self.analyze("--diagnostics")
        self.assertEqual(diagnosed.returncode, 0, diagnosed.stderr)
        diagnosed_report = json.loads(diagnosed.stdout)
        self.assertGreater(diagnosed_report.pop("run_id"), run_id)
        self.assertEqual(diagnosed_report, report)
        lines = diagnosed.stderr.decode().splitlines()
        routes, workflows, events, *_ = json.loads(next(line.removeprefix("diagnostics ") for line in lines
                                            if line.startswith("diagnostics ")))["checks"]
        undecided, template = routes["undecided"]
        listener, = workflows["undecided"]
        self.assertEqual((listener["source"]["name"], self.source_text(listener)),
                         (r"Fixture\WorkflowListener::onUnknownType", "onUnknownType"))
        self.assertEqual({self.source_text(entry) for entry in events["undecided"]},
                         {"onEvent", "onInherited", "onKnown", "onPlace", "onSeparate", "onTransition", "onUnknownType"})
        self.assertEqual(self.source_text(undecided), "$urls->generate($name)")
        self.assertEqual(template["locator"], twig[0]["locator"])
        self.assertEqual({line.split()[1] for line in lines if line.startswith("timing ")},
                         {"console", "routes", "twig", "php", "graph", "checks", "total"})

    def test_analyze_workflows(self):
        run = self.analyze()
        self.assertEqual(run.returncode, 0, run.stderr)
        findings = [finding for finding in json.loads(run.stdout)["findings"]
                    if finding["check"] == "workflows"]
        default = "debug:event-dispatcher"
        separate = "debug:event-dispatcher --dispatcher=fixture.separate_dispatcher"
        expected = (
            ("workflow_not_configured", "workflow.invoice.completed", "onInherited", default),
            ("workflow_place_not_configured", "workflow.article.enter.archived", "onPlace", default),
            ("workflow_transition_not_configured", "workflow.order.return.guard.reopen", "onTransition", default),
            ("workflow_not_configured", "workflow.invoice.leave", "onSeparate", separate),
            ("workflow_not_configured", "workflow.invoice.entered", None, default),
        )
        self.assertEqual(len(findings), len(expected))
        for finding, (reason, event, method, command) in zip(findings, expected):
            with self.subTest(event=event):
                subject = {"kind": "event", "name": event}
                if command == separate:
                    subject["dispatcher"] = "fixture.separate_dispatcher"
                registration = {"kind": "console", "command": command, "path": f"/{event}/0"}
                self.assertEqual(
                    (finding["reason"], finding["level"], finding["subject"], finding["registration"]),
                    (reason, "confirmed", subject, registration),
                )
                if method:
                    self.assertEqual(self.source_text(finding), method)
                    self.assertEqual(finding["source"],
                                     {"kind": "method", "name": rf"Fixture\WorkflowListener::{method}"})
                else:
                    self.assertEqual(finding["locator"], registration)
                    self.assertNotIn("source", finding)

    def test_analyze_event_classes(self):
        run = self.analyze()
        self.assertEqual(run.returncode, 0, run.stderr)
        findings = [finding for finding in json.loads(run.stdout)["findings"]
                    if finding["check"] == "event_classes"]
        for finding in findings:
            self.assertEqual(self.source_text(finding), "onDropped")
            del finding["locator"]
        self.assertEqual(findings, [{
            "check": "event_classes", "reason": "event_class_not_constructed",
            "level": "possible", "doubt": "construction_not_visible",
            "subject": {"kind": "class", "name": r"Fixture\DroppedEvent"},
            "source": {"kind": "method", "name": r"Fixture\EventClassListener::onDropped"},
            "registration": {"kind": "console", "command": "debug:event-dispatcher", "path": f"/{event}/0"},
        } for event in (r"Fixture\DroppedEvent", "fixture.dropped")])

    def test_analyze_templates(self):
        run = self.analyze("--diagnostics")
        self.assertEqual(run.returncode, 0, run.stderr)
        report = json.loads(run.stdout)

        def finding(path, user=None):
            user = {"subject": {"kind": "file", "name": f"templates/{user}"}} if user else {}
            return {
                "check": "templates", "level": "possible", "doubt": "use_not_visible",
                "reason": "template_used_only_by_unused" if user else "template_not_used",
                "source": {"kind": "file", "name": f"templates/{path}"},
                "locator": {"kind": "twig", "path": f"templates/{path}", "line": 1},
            } | user

        self.assertEqual([entry for entry in report["findings"] if entry["check"] == "templates"], [
            finding("archive/list.html.twig"),
            finding("archive/row.html.twig", "archive/list.html.twig"),
            finding("commented.html.twig"),
            finding("cycle/first.html.twig", "cycle/second.html.twig"),
            finding("cycle/second.html.twig", "cycle/first.html.twig"),
            finding("letters/any.html.twig"),
            finding("letters/note.txt.twig", "letters/any.html.twig"),
            finding("links.html.twig"),
            finding("theme/banner.html.twig"),
        ])
        diagnostics = json.loads(next(line.removeprefix("diagnostics ")
                                      for line in run.stderr.decode().splitlines()
                                      if line.startswith("diagnostics ")))["checks"][-1]
        unknown, = diagnostics["undecided"]
        override, order, refund, closed = report["undecided_templates"]
        self.assertEqual(override, {
            "reason": "vendor_template_overridden",
            "locator": {"kind": "twig", "line": 1, "path": "vendor/symfony/twig-bridge/Resources/views"
                                                           "/Email/default/notification/body.txt.twig"},
            "subject": {"kind": "file", "name": "templates/email/default/notification/body.txt.twig"},
        })
        for entry, name in ((order, "order"), (refund, "refund-short")):
            self.assertEqual((entry["reason"], entry["subject"]),
                             ("template_name_dynamic", {"kind": "file", "name": f"templates/mail/{name}.html.twig"}))
            self.assertEqual(self.source_text(entry), "$template .= '.html.twig'")
        self.assertEqual((closed["reason"], closed["subject"]),
                         ("template_name_dynamic", {"kind": "file", "name": "templates/pages/closed.html.twig"}))
        self.assertEqual(self.source_text(closed), "'pages/' . $page . '.html.twig'")
        self.assertEqual(unknown, {
            "reason": "template_name_unknown",
            "locator": {"kind": "twig", "path": "templates/pages/home.html.twig", "line": 4},
            "source": {"kind": "file", "name": "templates/pages/home.html.twig"},
        })
        # Every template is used, reported or listed as undecided.
        templates = len(list((FIXTURE / "templates").rglob("*.twig")))
        self.assertEqual(report["checks"][-1]["examined"] + len(report["undecided_templates"]), templates)

    def uses(self, subject, *args, cwd=FIXTURE):
        run = subprocess.run([self.binary, "usages", f"template:{subject}", "--json", *args],
                             cwd=cwd, capture_output=True)
        self.assertEqual((run.returncode, run.stderr), (0, b""))
        return json.loads(run.stdout)

    def test_template_uses(self):
        def places(answer):
            """Each place with its source, routes and the lines of its chain."""
            return [(
                place["group"],
                place["locator"]["path"],
                place.get("source", {}).get("name"),
                {route["name"]: route["controller"]["name"] for route in place.get("routes", [])},
                [step["locator"]["path"] for step in place["via"]],
            ) for place in answer["places"]]

        pages, show = "src/Pages.php", r"Fixture\Pages::show"
        composed = ("possible", pages, show, {}, [])
        home = {"fixture.pages.home": r"Fixture\Pages::home"}
        contact = {"fixture.pages.contact": r"Fixture\Pages::contact"}
        page = "templates/pages/contact.html.twig"
        for subject, expected in (
            # The call of Pages::about gives another name.
            ("pages/home.html.twig", [("loading_site", pages, show, home, [])]),
            ("pages/contact.html.twig", [("loading_site", pages, contact["fixture.pages.contact"], contact, [])]),
            ("pages/address.html.twig", [("loading_site", pages, contact["fixture.pages.contact"], contact, [page])]),
            ("grid/price.html.twig", [("named", pages, r"Fixture\Pages::grid", {}, [])]),
            ("mail/order.html.twig", [("possible", pages, r"Fixture\Pages::mail", {}, [])] * 3),
            ("cycle/first.html.twig", []),
        ):
            with self.subTest(subject=subject):
                answer = self.uses(subject)
                self.assertEqual(answer["subject"], {"kind": "template", "name": f"templates/{subject}"})
                found = places(answer)
                # The composed name in Pages::show can open every page.
                if subject.startswith("pages/") and subject != "pages/home.html.twig":
                    self.assertEqual(found.pop(), composed)
                self.assertEqual(found, expected)
        self.assertEqual(answer["templates"], [{
            "group": "loading_site", "template_possibly_unused": True,
            "locator": {"kind": "twig", "path": "templates/cycle/second.html.twig", "line": 1},
        }])
        self.assertEqual(answer["undecided"], [{"reason": "template_name_unknown", "count": 1}])

        menu = self.uses("@shared/menu.html.twig")
        self.assertEqual(menu, self.uses("shared/menu.html.twig"))
        self.assertEqual(menu, self.uses("./templates/shared/menu.html.twig", "--standalone"))
        self.assertEqual(places(menu), [
            ("loading_site", pages, show, home, ["templates/pages/home.html.twig"])])

        diagnosed = subprocess.run([self.binary, "usages", "template:pages/home.html.twig", "--diagnostics"],
                                   cwd=FIXTURE, capture_output=True, text=True)
        self.assertEqual(diagnosed.stdout, self.text("usages", "template:pages/home.html.twig"))
        self.assertEqual(diagnosed.stdout.splitlines()[-1],
                         r"src/Pages.php:23: loading_site in Fixture\Pages::show; "
                         r"routes fixture.pages.home (Fixture\Pages::home)")
        self.assertIn("templates/pages/home.html.twig:4: undecided templates: template_name_unknown",
                      diagnosed.stderr)
        self.assertIn("execution_mode=standalone", diagnosed.stderr)

    def test_template_uses_without_an_export(self):
        for command, status, payload in (
            ("debug:router", 7, MARKER), ("debug:twig", 7, MARKER), ("debug:twig", 0, json.dumps([MARKER])),
        ):
            with self.subTest(command=command, status=status), TemporaryDirectory() as directory:
                root = Path(directory)
                self.write_failing_source(root, command, "", status, payload)
                shutil.copytree(FIXTURE / "templates", root / "templates")
                usages = json.loads(self.run_cli("usages", SAVE, cwd=root).stdout)
                self.assertEqual(usages["occurrences"], self.query("usages", SAVE)["occurrences"])
                run = subprocess.run([self.binary, "usages", "template:pages/home.html.twig", "--json"],
                                     cwd=root, capture_output=True)
                if command == "debug:twig":
                    self.expect_failure(run, command)
                    continue
                self.assertEqual(run.returncode, 0, run.stderr)
                answer = json.loads(run.stdout)
                place, = answer["places"]
                self.assertEqual((place["source"]["name"], place.get("routes")), (r"Fixture\Pages::show", None))
                self.assertIn({"reason": "router_export_unavailable", "count": 1}, answer["undecided"])

    def test_rejected_commands_and_subjects(self):
        moved = "symgraph usages <subject>"
        callable_only = "--arg requires a php method or function"
        with TemporaryDirectory() as directory:
            for arguments, diagnostic in (
                *((("references", SAVE, *options), moved)
                  for options in ((), ("--help",), ("--arg", "0=value"), ("--project", MARKER))),
                *((("callers", SAVE, *options), "symgraph usages <callable>")
                  for options in ((), ("--help",), ("--arg", "0=value"), ("--console", MARKER))),
                *((("origins", HANDLER, *options), "symgraph usages <callable>") for options in ((), ("-h",))),
                *((("dependencies", subject), moved)
                  for subject in (EVENT, r"message:Fixture\Job", "template:pages/home.html.twig")),
                *((("usages", subject, "--arg", "0=value"), callable_only)
                  for subject in ("service:a", EVENT, r"message:Fixture\Job", "template:pages/home.html.twig")),
                (("analyze", "--diff", "--project", MARKER), "--diff is only accepted by history"),
                (("history", "2", "1", "--diff", "--project", MARKER), "--diff cannot be combined"),
                (("history", "--diff", "--diff", "--project", MARKER), "duplicate --diff"),
                (("history", "2", "0", "--project", MARKER), "positive decimal integer"),
                (("dependencies", SAVE, "--arg", "0=value"), "--arg is only accepted by usages"),
                (("usages", SAVE, "--calls"), "unknown option"),
                (("usages", SAVE, "--php-version", "8.5"), "--php-version is only accepted by"),
            ):
                with self.subTest(arguments=arguments):
                    run = subprocess.run([self.binary, *arguments], cwd=directory, capture_output=True)
                    self.expect_failure(run, diagnostic)
        self.expect_failure(self.run_cli("usages", r"Fixture\Store", "--arg", "0=value"), callable_only)
        self.expect_failure(self.run_cli("usages", "template:missing.html.twig"), "unknown subject")

    def test_analyze_without_route_export(self):
        for status, payload in ((7, MARKER), (0, MARKER), (0, json.dumps([MARKER]))):
            with self.subTest(status=status, payload=payload), TemporaryDirectory() as directory:
                root = Path(directory)
                self.write_failing_source(root, "debug:router", "", status, payload)
                run = self.analyze(cwd=root)
                self.assertEqual((run.returncode, run.stderr), (0, b""))
                self.assertNotIn(MARKER.encode(), run.stdout)
                report = json.loads(run.stdout)
                self.assertEqual({finding["check"] for finding in report["findings"]},
                                 {"workflows", "event_classes"})
                check, *others = report["checks"]
                self.assertEqual((check["status"], check["examined"]), ("unavailable", 0))
                self.assertEqual({other["status"] for other in others}, {"complete"})
                self.assertIn({"reason": "router_export_unavailable", "count": 1}, others[-1]["undecided"])
                self.assertEqual(check["unavailable"]["producer"], "router")
                if status:
                    self.assertIn(f"exit status {status}", check["unavailable"]["reason"])

    def test_analyze_without_twig_export(self):
        for status, payload in ((7, MARKER), (0, MARKER), (0, json.dumps([MARKER]))):
            with self.subTest(status=status, payload=payload), TemporaryDirectory() as directory:
                root = Path(directory)
                self.write_failing_source(root, "debug:twig", "", status, payload)
                # The temporary project has no Composer packages.
                (root / "src/Router.php").write_text(
                    "<?php namespace Symfony\\Component\\Routing\\Generator;\n"
                    "interface UrlGeneratorInterface"
                    " { public function generate(string $name, array $parameters = []): string; }\n"
                )
                run = self.analyze(cwd=root)
                self.assertEqual((run.returncode, run.stderr), (0, b""))
                self.assertNotIn(MARKER.encode(), run.stdout)
                report = json.loads(run.stdout)
                self.assertEqual([finding["subject"]["name"] for finding in report["findings"]
                                  if finding["check"] == "routes"], ["fixture.plain"])
                check = report["checks"][0]
                self.assertEqual(check["status"], "complete")
                self.assertIn({"reason": "twig_export_unavailable", "count": 1}, check["undecided"])
                templates = report["checks"][-1]
                self.assertEqual((templates["check"], templates["status"], templates["examined"]),
                                 ("templates", "unavailable", 0))
                failure = templates["unavailable"]
                self.assertEqual(failure["producer"], "twig")
                if status:
                    self.assertIn(f"exit status {status}", failure["reason"])

    def test_analyze_rejects_query_options(self):
        for arguments, diagnostic in (
            (("--standalone",), "query options"),
            (("--limit=1",), "query options"),
            (("--offset=1",), "query options"),
            (("--arg=0=value",), "query options"),
            ((SAVE,), "does not accept a subject"),
            (("--php-version=",), "empty --php-version"),
            (("--php-version", "8.5", "--php-version=8.4"), "duplicate --php-version"),
            *(((f"--php-version={version}",), "must be x.y or x.y.z")
              for version in ("8", "8.x", "8.+5", "8.256", "8.5.0.1")),
        ):
            with self.subTest(arguments=arguments), TemporaryDirectory() as directory:
                self.expect_failure(self.analyze(*arguments, cwd=directory), diagnostic)


class DaemonAcceptance(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.path = self.directory / "path"
        self.path.mkdir()
        for tool in ("php", "mkdir", "sleep", "sh"):
            (self.path / tool).symlink_to(shutil.which(tool))
        git = self.path / "git"
        git.write_text("""#!/bin/sh
case "$1 ${3:-}" in
    'symbolic-ref --short') IFS= read -r branch < branch-name && printf '%s\n' "$branch"; exit ;;
    'rev-parse HEAD^{commit}') [ -f branch-name ] && IFS= read -r commit < tree-id && printf '%s\n' "$commit"; exit ;;
    'status -z') [ -f branch-name ] && { [ ! -f dirty ] || printf '?? changed\\000'; }; exit ;;
esac
[ "$#" -eq 3 ] && [ "$1" = rev-parse ] &&
    [ "$2" = --verify ] && [ "$3" = 'HEAD^{tree}' ] || exit 2
if [ -n "${GIT_DIR:-}${GIT_WORK_TREE:-}${GIT_COMMON_DIR:-}" ]; then exit 3; fi
if [ "${FIXTURE_DELAY_GIT:-}" = 1 ] && mkdir delayed 2>/dev/null; then
    attempt=0
    while [ ! -f continue ] && [ "$attempt" -lt 200 ]; do
        sleep .05
        attempt=$((attempt + 1))
    done
    [ -f continue ] || exit 1
fi
if [ -f slow-git ]; then sleep 6; fi
if [ -f fail-recheck ]; then
    IFS= read -r successes < fail-recheck
    [ "$successes" -gt 0 ] || exit 1
    echo "$((successes - 1))" > fail-recheck
fi
IFS= read -r tree < tree-id || exit 1
printf '%s\n' "$tree"
""")
        git.chmod(0o700)
        self.home = self.directory / "home"
        self.home.mkdir()
        self.environment = dict(os.environ, PATH=str(self.path), HOME=str(self.home))
        self.environment.pop("FIXTURE_DELAY_GIT", None)
        self.root = self.project("app")

    def project(self, name):
        root = self.directory / name
        root.mkdir()
        self.addCleanup(self.stop, root)
        (root / "src").mkdir()
        (root / "bin").mkdir()
        (root / "composer.json").write_text(r'{"autoload":{"psr-4":{"Fixture\\":"src/"}}}')
        self.write_source(root, 1)
        (root / "bin/console").write_text("""<?php
if ($argv[1] === 'debug:event-dispatcher') {
    echo '{}';
    exit;
}
if (file_exists('failure')) {
    fwrite(STDERR, 'SYNTHETIC_PRIVATE_CONSOLE_VALUE');
    exit(7);
}
if (file_exists('block') && !getenv('FIXTURE_SKIP_BLOCK')) {
    touch('entered');
    $deadline = microtime(true) + 20;
    while (!file_exists('release') && microtime(true) < $deadline) {
        usleep(10000);
    }
    if (!file_exists('release')) {
        exit(8);
    }
}
echo json_encode(['definitions' => ['fixture.service' => [
    'class' => getenv('FIXTURE_CLASS') ?: 'Fixture\\Store'
]], 'aliases' => (object) [], 'services' => (object) []]);
""")
        self.write_tree(root, "a")
        return root

    def write_tree(self, root, digit):
        (root / "tree-id").write_text(digit * 40 + "\n")

    def write_source(self, root, calls):
        (root / "src/Store.php").write_text(
            "<?php namespace Fixture; class Store { function save() {} }\n"
            "function caller() { $store = new Store(); "
            + "$store->save(); " * calls + "}\n"
        )

    def cli(self, *args, root=None, binary=None, env=None):
        return subprocess.run(
            [binary or self.binary, "--json", *args], cwd=root or self.root,
            env=self.environment if env is None else env,
            capture_output=True, timeout=25,
        )

    def success(self, result, diagnostic=False):
        self.assertEqual(result.returncode, 0, result.stderr)
        if not diagnostic:
            self.assertEqual(result.stderr, b"")
        return result.stdout

    def diagnostics(self, result):
        self.success(result, diagnostic=True)
        return json.loads(next(
            line.removeprefix(b"diagnostics ") for line in result.stderr.splitlines()
            if line.startswith(b"diagnostics ")
        ))

    def stop(self, root):
        self.assertEqual(self.success(self.cli("daemon", "stop", "--no-config", root=root)), b"")

    def callers(self, *args, **kwargs):
        return self.cli(*args, "usages", SAVE, **kwargs)

    def count(self, result):
        return json.loads(self.success(result))["total"]

    def wait_for(self, condition):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if value := condition():
                return value
            time.sleep(0.01)
        self.fail("Timed out waiting for fixture process state")

    def daemon_endpoint(self, root=None):
        # Match the temporary project cwd before reading daemon descriptors.
        for process in Path("/proc").glob("[0-9]*"):
            try:
                if (process / "cwd").readlink() != (root or self.root):
                    continue
                if b"--internal-daemon\0" not in (process / "cmdline").read_bytes():
                    continue
                for fd in (process / "fd").iterdir():
                    path = fd.readlink()
                    if path.name == "owner.lock" and path.is_absolute():
                        return path.with_name("daemon.sock")
            except OSError:
                continue

    def refuses_connections(self, endpoint):
        with socket.socket(socket.AF_UNIX) as stream:
            try:
                stream.connect(str(endpoint))
            except ConnectionRefusedError:
                return True
        return False

    def exchange(self, stream, message):
        payload = json.dumps(message).encode()
        stream.sendall(struct.pack(">I", len(payload)) + payload)

    def identity(self, endpoint):
        with socket.socket(socket.AF_UNIX) as stream:
            stream.settimeout(5)
            stream.connect(str(endpoint))
            self.exchange(stream, "Identify")
            with stream.makefile("rb") as reader:
                size, = struct.unpack(">I", reader.read(4))
                return json.loads(reader.read(size))

    def test_default_page_size(self):
        self.write_source(self.root, 51)
        first = json.loads(self.success(self.callers()))
        self.assertEqual(first["total"], 51)
        self.assertEqual(len(first["occurrences"]), 50)
        self.assertTrue(first["truncated"])
        last = json.loads(self.success(self.callers("--offset", "50")))
        self.assertEqual(last["total"], 51)
        self.assertEqual(len(last["occurrences"]), 1)
        self.assertFalse(last["truncated"])
        full = json.loads(self.success(self.callers("--limit", "51")))
        self.assertEqual(first["occurrences"] + last["occurrences"], full["occurrences"])

    def test_call_argument_filters(self):
        matching = (4, 8, 12, 16, 20, 24)
        calls = [
            "$store->save('record', 'flag=ready')" if index in matching else
            ("$store->save('record', 'other')" if index % 2 else
             "$store->save('other', 'flag=ready')")
            for index in range(33)
        ]
        source = (
            "<?php namespace Fixture; class Store { function save($kind, $value) {} }\n"
            "function caller() { $store = new Store(); " + "; ".join(calls) + "; }"
        )
        (self.root / "src/Store.php").write_text(source)
        full = json.loads(self.success(self.callers("--limit", "33")))
        self.assertEqual(full["total"], 33)
        expected = [full["occurrences"][index] for index in matching]
        for occurrence in expected:
            locator = occurrence["locator"]
            self.assertEqual(source[locator["start"]:locator["end"]], calls[matching[0]])

        filters = ("--arg", "0=record", "--arg=1=flag=ready")
        filtered = self.callers(*filters, "--offset", "1", "--limit", "2", "--diagnostics")
        self.assertEqual(self.diagnostics(filtered)["cache_outcome"], "hit")
        page = json.loads(filtered.stdout)
        self.assertIs(page["filtered"], True)
        self.assertNotIn("filtered", full)
        self.assertEqual(page["total"], 6)
        self.assertEqual(page["occurrences"], expected[1:3])
        self.assertTrue(page["truncated"])
        for value in (b"flag=ready", b"record", b"call_arguments"):
            self.assertNotIn(value, filtered.stdout + filtered.stderr)
        last = self.callers(*filters, "--offset", "5", "--limit", "2")
        self.assertEqual(json.loads(self.success(last))["occurrences"], expected[5:])
        self.assertFalse(json.loads(last.stdout)["truncated"])
        empty = self.callers("--arg=1=")
        self.assertEqual(self.count(empty), 0)
        self.assertEqual(json.loads(empty.stdout)["occurrences"], [])
        self.assertEqual(self.success(self.callers(
            *filters, "--offset", "1", "--limit", "2", "--standalone"
        )), filtered.stdout)

        large_filters = ("--arg=0=" + "x" * 100_000,) * 11
        for mode in ((), ("--standalone",)):
            large = self.callers(*large_filters, *mode)
            self.assertNotEqual(large.returncode, 0)
            self.assertEqual(large.stdout, b"")
            self.assertEqual(large.stderr, b"filtered query exceeds the request size limit\n")

        (self.root / "tree-id").unlink()
        self.assertEqual(self.success(self.callers(
            *filters, "--offset", "1", "--limit", "2"
        )), filtered.stdout)

        for args in (
            ("usages", SAVE, "--arg"),
            ("usages", SAVE, "--arg", "SYNTHETIC_FILTER_VALUE"),
            ("usages", SAVE, "--arg=+0=SYNTHETIC_FILTER_VALUE"),
            ("usages", SAVE, "--arg=999999999999999999999999=SYNTHETIC_FILTER_VALUE"),
            ("dependencies", SAVE, "--arg=0=SYNTHETIC_FILTER_VALUE"),
            ("rebuild", "--arg=0=SYNTHETIC_FILTER_VALUE"),
            ("daemon", "stop", "--arg=0=SYNTHETIC_FILTER_VALUE"),
        ):
            with self.subTest(args=args):
                result = self.cli(*args)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, b"")
                self.assertNotIn(b"SYNTHETIC_FILTER_VALUE", result.stderr)

    def test_listener_usages_parity(self):
        for name in ("src", "vendor"):
            shutil.copytree(FIXTURE / name, self.root / name, dirs_exist_ok=True)
        shutil.copyfile(FIXTURE / "composer.json", self.root / "composer.json")
        launcher = self.root / "bin/console"
        launcher.write_text(launcher.read_text().replace(
            "echo '{}';",
            r"""echo json_encode(['fixture.named' => [[
    'type' => 'closure', 'class' => 'Fixture\Listener', 'name' => 'onEvent', 'priority' => 11
]]]);""",
        ))
        result = self.cli("usages", HANDLER, "--diagnostics")
        self.assertEqual(self.diagnostics(result)["execution_mode"], "daemon")
        self.assertEqual(result.stdout, self.success(self.cli("usages", HANDLER, "--standalone")))
        answer = json.loads(result.stdout)
        self.assertEqual(answer["relations"], [
            {"relation": "listened_by", "count": 1}, {"relation": "dispatches", "count": 5},
        ])
        dispatches = answer["occurrences"][1:]
        def location(fact):
            locator = fact["locator"]
            return locator["path"], locator["line"]

        self.assertCountEqual(
            [location(fact) for fact in dispatches],
            [("src/Processor.php", 16), ("src/Processor.php", 27),
             ("src/WiredDispatch.php", 22), ("src/WiredDispatch.php", 24),
             ("src/WiredDispatch.php", 30)],
        )
        wrapped, = [fact for fact in dispatches
                    if fact["source"]["name"] == r"Fixture\WiredDispatch::throughWrapper"]
        self.assertCountEqual(
            [(path["dispatch"]["path"], path["dispatch"]["line"])
             for path in wrapped["details"]["dispatch_path"]],
            [("src/WiredDispatch.php", 36), ("src/WiredDispatch.php", 37)],
        )
        for fact in dispatches:
            self.assertEqual(fact["resolution"], "possible")
            self.assertEqual(names(fact), {"fixture.named"})
            details = fact.get("details", {})
            self.assertNotIn("dispatcher", details)
            for path in details.get("dispatch_path", []):
                self.assertNotIn("dispatcher", path)
        for mode in ((), ("--standalone",)):
            error = self.cli("usages", r"Fixture\Listener", "--arg", "0=value", *mode)
            self.assertNotEqual(error.returncode, 0)
            self.assertEqual(error.stderr, b"--arg requires a PHP method or function\n")

    def test_cache_and_output(self):
        cold = self.callers("--diagnostics")
        self.assertEqual(self.diagnostics(cold)["reason"], "started")
        self.assertEqual(self.diagnostics(cold)["cache_outcome"], "built")
        warm = self.callers("--diagnostics")
        self.assertEqual(self.diagnostics(warm)["cache_outcome"], "hit")
        self.assertEqual(self.diagnostics(warm)["execution_mode"], "daemon")
        self.assertEqual(
            {line.split()[1] for line in warm.stderr.splitlines() if line.startswith(b"timing ")},
            {b"query", b"total"},
        )
        self.assertEqual(cold.stdout, warm.stdout)
        self.assertEqual(cold.stdout, self.success(self.callers("--standalone")))
        self.assertEqual(cold.stdout, self.success(self.callers()))

        # A successful Git lookup can take longer than the socket handshake timeout.
        slow_git = self.root / "slow-git"
        slow_git.touch()
        self.assertEqual(cold.stdout, self.success(self.callers()))
        slow_git.unlink()

        self.stop(self.root)
        errors = [self.cli(*flags, "usages", r"Fixture\Missing")
                  for flags in ((), (), ("--standalone",))]
        for error in errors:
            self.assertNotEqual(error.returncode, 0)
            self.assertEqual(error.stdout, b"")
            self.assertIn(b"unknown", error.stderr.lower())
            self.assertEqual(error.stderr, errors[0].stderr)

        self.assertEqual(self.diagnostics(self.callers("--diagnostics"))["cache_outcome"], "hit")
        self.write_source(self.root, 2)
        self.assertEqual(self.count(self.callers()), 1)
        self.assertEqual(self.count(self.callers("--standalone")), 2)
        self.assertEqual(self.success(self.cli("rebuild")), b"")
        full = json.loads(self.success(self.callers()))
        self.assertEqual(full["total"], 2)
        page = self.callers("--limit=1", "--offset=1", "--diagnostics")
        self.assertEqual(self.diagnostics(page)["cache_outcome"], "hit")
        self.assertEqual(json.loads(page.stdout), dict(full, occurrences=full["occurrences"][1:]))
        self.assertEqual(page.stdout, self.success(self.callers("--standalone", "--limit=1", "--offset=1")))
        self.write_source(self.root, 3)
        self.write_tree(self.root, "b")
        failure = self.root / "failure"
        failure.touch()
        failed = self.callers()
        self.assertNotEqual(failed.returncode, 0)
        self.assertEqual(failed.stdout, b"")
        self.assertIn(b"debug:container", failed.stderr)
        self.assertNotIn(MARKER.encode(), failed.stderr)
        failure.unlink()
        self.assertEqual(self.count(self.callers()), 3)

    def test_analyze_reads_current_files(self):
        console = self.root / "bin/console"
        console.write_text(console.read_text().replace("<?php\n", """<?php
if ($argv[1] === 'debug:router') {
    echo '{"home":{"path":"/","defaults":[]}}';
    exit;
}
""", 1))
        (self.root / "src/Router.php").write_text(
            "<?php namespace Symfony\\Component\\Routing\\Generator;\n"
            "interface UrlGeneratorInterface { public function generate(string $name): string; }\n"
        )
        links = self.root / "src/Links.php"
        source = (
            "<?php namespace Fixture;\n"
            "function link(\\Symfony\\Component\\Routing\\Generator\\UrlGeneratorInterface $urls)"
            " { $urls->generate('%s'); }\n"
        )
        links.write_text(source % "home")
        callers = r"Symfony\Component\Routing\Generator\UrlGeneratorInterface::generate"

        def report():
            return json.loads(self.success(self.cli("analyze")))

        self.assertEqual(report()["findings"], [])
        self.assertIsNotNone(self.daemon_endpoint())
        links.write_text("\n" + source % "gone")
        finding, = report()["findings"]
        self.assertEqual((finding["subject"]["name"], finding["locator"]["line"]), ("gone", 3))
        cached = self.cli("usages", callers, "--diagnostics")
        self.assertEqual(self.diagnostics(cached)["cache_outcome"], "hit")
        self.assertEqual([call["locator"]["line"] for call in json.loads(cached.stdout)["occurrences"]], [3])

        links.write_text("<?php function count_up(mixed $value) { return (integer) $value; }")
        for options, version, levels in (
            ((), "8.6.0", ["deprecated"]),
            (("--php-version", "8.5"), "8.5.0", ["deprecated"]),
            (("--php-version=8.4.1",), "8.4.1", []),
        ):
            current = json.loads(self.success(self.cli("analyze", *options)))
            self.assertEqual([finding["level"] for finding in current["findings"]], levels)
            self.assertEqual(current["php_version"], version)

        # An unfinished edit hides references without failing the command.
        links.write_text("<?php function link( {")
        current = report()
        self.assertEqual(current["findings"], [])
        self.assertEqual(current["checks"][0]["undecided"], [{"reason": "php_parse_error", "count": 1}])

        self.stop(self.root)
        (self.root / "tree-id").unlink()
        fallback = report()
        self.assertGreater(fallback.pop("run_id"), current.pop("run_id"))
        self.assertEqual(fallback, current)
        self.assertIsNone(self.daemon_endpoint())

    def test_analyze_without_a_usable_daemon(self):
        report = json.loads(self.success(self.cli("analyze")))
        run_id = report.pop("run_id")
        endpoint = self.wait_for(self.daemon_endpoint)
        self.stop(self.root)

        def forbidden_directory():
            endpoint.parent.chmod(0o755)
            return lambda: endpoint.parent.chmod(0o700)

        def blocked_socket():
            endpoint.mkdir()
            return endpoint.rmdir

        for obstacle, error in ((forbidden_directory, b"cannot coordinate daemon\n"),
                                (blocked_socket, b"cannot locate daemon\n")):
            with self.subTest(obstacle=obstacle.__name__):
                remove = obstacle()
                try:
                    run = self.cli("analyze", "--diagnostics")
                    fallback = json.loads(self.success(run, diagnostic=True))
                    self.assertGreater(fallback.pop("run_id"), run_id)
                    self.assertEqual(fallback, report)
                    self.assertLessEqual({"execution_mode": "standalone", "reason": "daemon_unavailable"}.items(),
                                         self.diagnostics(run).items())
                    for command in (("rebuild",), ("usages", SAVE), ("usages", "template:a.html.twig")):
                        failed = self.cli(*command)
                        self.assertEqual((failed.returncode, failed.stdout, failed.stderr), (1, b"", error))
                finally:
                    remove()

        # The daemon has the request, so the client does not repeat it.
        (self.root / "block").touch()
        with ThreadPoolExecutor(max_workers=1) as pool:
            try:
                lost = pool.submit(self.cli, "analyze")
                self.wait_for((self.root / "entered").exists)
                with socket.socket(socket.AF_UNIX) as stream:
                    stream.connect(str(endpoint))
                    process, = struct.unpack("i8x", stream.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
                os.kill(process, signal.SIGKILL)
                result = lost.result()
                self.assertEqual((result.returncode, result.stdout, result.stderr),
                                 (1, b"", b"daemon response failed\n"))
            finally:
                (self.root / "release").touch()

    def test_commit_while_analyze_waits_for_the_daemon(self):
        branch = self.root / "branch-name"
        branch.write_text("before-drain\n")
        self.success(self.cli("rebuild"))
        (self.root / "block").touch()
        with ThreadPoolExecutor(max_workers=2) as pool:
            try:
                rebuild = pool.submit(self.cli, "rebuild")
                self.wait_for((self.root / "entered").exists)
                endpoint = self.wait_for(self.daemon_endpoint)
                analyze = pool.submit(self.cli, "analyze", "--diagnostics")
                self.wait_for(lambda: self.refuses_connections(endpoint))
                self.write_tree(self.root, "b")
                branch.write_text("after-drain\n")
                (self.root / "dirty").touch()
                (self.root / "release").touch()
                self.success(rebuild.result())
                finished = analyze.result()
                self.assertEqual(self.diagnostics(finished)["cache_outcome"], "built")
                run = json.loads(finished.stdout)["run_id"]
                metadata = json.loads(self.success(self.cli("history", str(run))))["metadata"]
                self.assertEqual((metadata["branch"], metadata["commit"], metadata["dirty"]),
                                 ("after-drain", "b" * 40, True))
            finally:
                (self.root / "release").touch()
        self.assertEqual(self.diagnostics(self.callers("--diagnostics"))["cache_outcome"], "hit")

    def test_history_records_git_before_extraction(self):
        branch = self.root / "branch-name"
        branch.write_text("at-build\n")
        (self.root / "block").touch()
        with ThreadPoolExecutor(max_workers=1) as pool:
            try:
                analyze = pool.submit(subprocess.run, [self.binary, "analyze"],
                                      cwd=self.root, env=self.environment,
                                      capture_output=True, timeout=25)
                self.wait_for((self.root / "entered").exists)
                branch.write_text("during-build\n")
                self.write_tree(self.root, "b")
                (self.root / "dirty").touch()
            finally:
                (self.root / "release").touch()
            report = self.success(analyze.result()).decode()
        listing = json.loads(self.success(self.cli("history")))
        row, = listing["runs"]
        run_id = row["run_id"]
        metadata = json.loads(self.success(self.cli("history", str(run_id))))["metadata"]
        self.assertEqual((metadata["branch"], metadata["commit"], metadata["dirty"]),
                         ("at-build", "a" * 40, False))
        self.assertIn(f" [run {run_id}]", report.splitlines()[0])

        def history_text(*args):
            return self.success(subprocess.run(
                [self.binary, "history", *args], cwd=self.root, env=self.environment,
                capture_output=True, timeout=25,
            )).decode()

        heading = f"Analysis history for {self.root.resolve()}"
        totals = ", ".join(f"{row['total'][level]} {level}"
                           for level in ("confirmed", "possible", "deprecated"))
        self.assertEqual(history_text().splitlines(),
                         [heading, f"run {run_id}  {metadata['time']}  at-build  {totals}"])
        replay_heading, _, replay_body = history_text(str(run_id)).split("\n", 2)
        self.assertEqual(replay_heading, heading)
        self.assertEqual(replay_body, report)

    def test_history_selection_after_wrapper_removal_and_private_storage_failure(self):
        alias = self.directory / "alias"
        alias.symlink_to(self.root, target_is_directory=True)
        self.assertEqual(json.loads(self.success(self.cli("history"))),
                         {"project": str(self.root), "runs": []})
        # Force the standalone path and select a non-PHP single-word wrapper.
        (self.root / "tree-id").unlink()
        launcher = self.root / "bin/launcher"
        launcher.write_text('#!/bin/sh\nexec php bin/console "$@"\n')
        launcher.chmod(0o700)
        default_id = json.loads(self.success(self.cli("analyze")))["run_id"]
        other = self.project("other")
        (other / "tree-id").unlink()
        self.assertEqual(json.loads(self.success(self.cli("history", root=other))),
                         {"project": str(other.resolve()), "runs": []})
        self.assertIn(b"unknown or expired", self.cli("history", str(default_id), root=other).stderr)
        self.assertEqual(json.loads(self.success(self.cli("analyze", root=other)))["run_id"], default_id)
        for root in (self.root, other):
            listing = json.loads(self.success(self.cli("history", root=root)))
            self.assertEqual((listing["project"], [row["run_id"] for row in listing["runs"]]),
                             (str(root.resolve()), [default_id]))
        flags = ("--console", "./bin/launcher", "--save-config")
        custom = json.loads(self.success(self.cli("analyze", *flags)))
        run_id = custom["run_id"]
        listing = self.cli("history", "--project", str(alias))
        runs = json.loads(self.success(listing))
        self.assertEqual(runs["project"], str(self.root))
        self.assertEqual([row["run_id"] for row in runs["runs"]], [run_id])
        self.assertNotIn(b"./bin/launcher", listing.stdout)
        default = json.loads(self.success(self.cli("history", "--no-config")))["runs"]
        self.assertEqual(len(default), 1)
        self.assertLess(default[0]["run_id"], run_id)
        self.assertIn(b"different Console selection",
                      self.cli("history", str(run_id), "--no-config").stderr)

        settings, = (self.home / ".config/symgraph").iterdir()
        history = Path(f"/tmp/symgraph-history-{os.geteuid()}") / settings.stem
        record = history / f"{run_id}.json"
        self.assertEqual(stat.S_IMODE(history.parent.stat().st_mode), 0o700)
        self.assertEqual(stat.S_IMODE(history.stat().st_mode), 0o700)
        self.assertEqual(stat.S_IMODE(record.stat().st_mode), 0o600)
        history.chmod(0o755)
        try:
            unavailable = self.cli("history", str(run_id))
            self.assertEqual((unavailable.returncode, unavailable.stdout, unavailable.stderr),
                             (1, b"", b"analysis history unavailable\n"))
            unsaved = self.cli("analyze", *flags)
            self.assertEqual((unsaved.returncode, unsaved.stderr),
                             (0, b"warning: cannot save analysis history\n"))
            self.assertEqual(json.loads(unsaved.stdout),
                             {key: value for key, value in custom.items() if key != "run_id"})
        finally:
            history.chmod(0o700)

        moved = record.with_suffix(".bak")
        record.rename(moved)
        record.symlink_to(moved)
        try:
            unavailable = self.cli("history", str(run_id))
            self.assertEqual((unavailable.returncode, unavailable.stdout, unavailable.stderr),
                             (1, b"", b"analysis history unavailable\n"))
        finally:
            record.unlink()
            moved.rename(record)
        self.assertIn(b"two retained runs", self.cli("history", "--diff").stderr)
        second = json.loads(self.success(self.cli("analyze", *flags)))
        second_id = second["run_id"]
        self.success(self.cli("analyze", "--no-config"))
        latest = json.loads(self.success(self.cli("history", "--diff")))
        self.assertEqual((latest["from"]["run_id"], latest["to"]["run_id"]), (run_id, second_id))
        self.assertIn(b"different Console selection",
                      self.cli("history", str(run_id), str(default_id)).stderr)
        self.assertIn(b"unknown or expired", self.cli("history", "999999", str(run_id)).stderr)
        launcher.unlink()
        settings.write_text("invalid saved settings")
        saved = json.loads(self.success(self.cli("history", str(run_id))))
        self.assertEqual(saved.pop("project"), str(self.root))
        self.assertIn("time", saved.pop("metadata"))
        self.assertEqual(saved, custom)
        offline = json.loads(self.success(self.cli("history", str(run_id), str(second_id))))
        self.assertEqual((offline["from"]["run_id"], offline["to"]["run_id"]), (second_id, run_id))
        self.assertEqual(offline["total"], dict(new=0, disappeared=0, inconclusive=0,
                                                unchanged=len(custom["findings"])))
        self.assertIsNone(self.daemon_endpoint())

    def test_history_comparison_matches_shifted_findings_and_scopes_twig_loss(self):
        (self.root / "tree-id").unlink()
        (self.root / "bin/console").write_text(r"""<?php
switch ($argv[1]) {
case 'debug:event-dispatcher': echo '{}'; break;
case 'debug:router': echo '{"home":{"path":"/","defaults":[]}}'; break;
case 'debug:twig':
    if (file_exists('twig-unavailable')) { exit(7); }
    echo '{"functions":{},"loader_paths":{"(None)":["templates"]}}';
    break;
default: echo '{"definitions":{"twig.command.debug":{"class":"TwigCommand"}},"aliases":{},"services":{}}';
}
""")
        (self.root / "src/Router.php").write_text(
            r"<?php namespace Symfony\Component\Routing\Generator;"
            "interface UrlGeneratorInterface { public function generate(string $name): string; }"
        )
        (self.root / "vendor").mkdir()
        (self.root / "vendor/Column.php").write_text(r"""<?php
namespace Doctrine\ORM\Mapping;
#[\Attribute] final class Column {
    public function __construct(?string $name = null, ?string $type = null, bool $nullable = false) {}
}
""")
        links = self.root / "src/Links.php"
        php = r"""<?php
class Document {
    #[\Doctrine\ORM\Mapping\Column(nullable: true)]
    private string $label;
}
/** @deprecated */
function previous(): void {}
function current(): void { previous(); }
new class {
    public function routes(\Symfony\Component\Routing\Generator\UrlGeneratorInterface $urls): void {
        $urls->generate('php.missing');
        $urls->generate('php.missing');
        $this->requiresArgument();
    }
    private function requiresArgument(string $name): void {}
};
"""
        links.write_text(php)
        (self.root / "templates").mkdir()
        twig = self.root / "templates/page.html.twig"
        twig.write_text("{{ path('twig.missing') }}\n")

        def analyze(*flags):
            return json.loads(self.success(self.cli("analyze", *flags)))

        def compare(to, from_):
            return json.loads(self.success(self.cli("history", str(to["run_id"]), str(from_["run_id"]))))

        before = analyze()
        self.assertEqual({entry["check"] for entry in before["findings"]},
                         {"certain_errors", "deprecations", "entity_nullability", "routes", "templates"})
        links.write_text(php.replace("<?php\n", "<?php\n\n\n"))
        twig.write_text("\n\n" + twig.read_text())
        moved = analyze()
        self.assertNotEqual(before["findings"], moved["findings"])
        self.assertEqual(compare(moved, before)["total"], dict(
            new=0, disappeared=0, unchanged=len(before["findings"]), inconclusive=0,
        ))
        # Exact matching is one-to-one when two shifted sites have the same comparison key.
        # Changing the required member changes the Mago message without changing the route identity.
        links.write_text(php.replace("        $urls->generate('php.missing');\n", "", 1)
                            .replace("requiresArgument", "requiresDifferentArgument"))
        fewer = analyze("--php-version", "8.5")
        diff = compare(fewer, moved)
        self.assertEqual(diff["total"], dict(new=1, disappeared=2,
                                             unchanged=len(moved["findings"]) - 2, inconclusive=0))
        self.assertIn("requiresDifferentArgument", diff["new"][0]["message"])
        self.assertEqual(diff["to"]["php_version"], "8.5.0")
        self.assertIn("symgraph_version", diff["from"])

        marker = self.root / "twig-unavailable"
        marker.touch()
        links.write_text(links.read_text().replace("php.missing", "php.other"))
        missing = analyze()
        diff = compare(missing, fewer)
        self.assertEqual([entry["subject"]["name"] for entry in diff["new"]], ["php.other"])
        self.assertEqual([entry["subject"]["name"] for entry in diff["disappeared"]], ["php.missing"])
        self.assertEqual({entry["finding"]["check"] for entry in diff["inconclusive"]},
                         {"routes", "templates"})
        routes = next(entry for entry in diff["coverage_changes"] if entry["check"] == "routes")
        self.assertEqual(routes["to"]["undecided"], [{"count": 1, "reason": "twig_export_unavailable"}])
        self.assertIn("twig_export_unavailable",
                      [entry["coverage"]["reason"] for entry in diff["inconclusive"]])
        marker.unlink()
        restored = analyze()
        recovery = compare(restored, missing)
        self.assertTrue(recovery["inconclusive"])
        self.assertEqual({entry["direction"] for entry in recovery["inconclusive"]}, {"new"})
        text = self.success(subprocess.run(
            [self.binary, "history", "--diff"], cwd=self.root, env=self.environment,
            capture_output=True, timeout=25,
        )).decode()
        self.assertIn(f"From run {missing['run_id']} (PHP ", text)
        self.assertIn(f" to run {restored['run_id']} (PHP ", text)
        self.assertIn("SymGraph", text)
        self.assertIn("Inconclusive findings", text)
        self.assertIn("recovered twig_export_unavailable", text)

        caller = self.root / "templates/caller.html.twig"
        caller.write_text("{{ include('page.html.twig') }}")
        (self.root / "src/Render.php").write_text(
            r"<?php function renderPage(\Twig\Environment $twig): string"
            " { return $twig->render('caller.html.twig'); }"
        )
        used = analyze()
        used_routes = [entry for entry in used["findings"] if entry["check"] == "routes"]
        self.assertEqual(len(used_routes), 2)
        self.assertFalse(any(entry.get("template_possibly_unused") for entry in used_routes))
        self.assertTrue(any(entry.get("template_possibly_unused") for entry in restored["findings"]))
        annotation_diff = compare(used, restored)
        with self.subTest("route finding with changed template annotation"):
            self.assertEqual(annotation_diff["total"],
                             dict(new=0, disappeared=1, unchanged=len(used["findings"]), inconclusive=0))

        caller.write_text("{{ include(")
        broken = analyze()
        for to, from_, direction in ((broken, used, "new"), (used, broken, "disappeared")):
            diff = compare(to, from_)
            page, = [entry for entry in diff["inconclusive"]
                     if entry["finding"]["check"] == "templates"
                     and entry["finding"]["source"]["name"] == "templates/page.html.twig"]
            self.assertEqual((page["direction"], page["coverage"]["run_id"], page["coverage"]["reason"]),
                             (direction, broken["run_id"], "twig_syntax_error"))

    def test_history_comparison_scopes_swapped_listener_losses_and_matches_reindexing(self):
        (self.root / "tree-id").unlink()
        console = self.root / "bin/console"
        console.write_text(console.read_text().replace("echo '{}';", "readfile('events.json');", 1))
        (self.root / "src/Listeners.php").write_text(r"""<?php
namespace Fixture;
class Listeners {
    public function one(Event $event): void {}
    public function two(Event $event): void {}
    public function sibling(Event $event): void {}
}
""")
        event_class = self.root / "src/Event.php"
        event_class.write_text(r"<?php namespace Fixture; class Event {}")
        first, second, sibling = "workflow.a/one.entered", "workflow.b~two.entered", "workflow.sibling.entered"

        def listener(method):
            return {"type": "closure", "class": r"Fixture\Listeners", "name": method, "priority": 0}

        def analyze(events):
            (self.root / "events.json").write_text(json.dumps(events))
            return json.loads(self.success(self.cli("analyze")))

        indexed = analyze({first: [listener("one"), listener("two")], second: "unusable",
                           sibling: [listener("sibling")]})
        shifted = analyze({first: [listener("two")], second: "unusable", sibling: [listener("sibling")]})
        diff = json.loads(self.success(self.cli("history", "--diff")))
        self.assertEqual(diff["total"], dict(new=0, disappeared=2, inconclusive=0,
                                             unchanged=len(shifted["findings"])))
        self.assertEqual({entry["source"]["name"] for entry in diff["disappeared"]},
                         {r"Fixture\Listeners::one"})
        self.assertEqual(diff["from"]["run_id"], indexed["run_id"])

        swapped = analyze({first: "unusable", second: [listener("one")], sibling: [listener("sibling")]})
        for to, from_, lost, recovered in ((swapped, shifted, first, second),
                                           (shifted, swapped, second, first)):
            diff = json.loads(self.success(self.cli("history", str(to["run_id"]), str(from_["run_id"]))))
            self.assertEqual(diff["total"], dict(new=0, disappeared=0, unchanged=2, inconclusive=4))
            changes = {entry["check"]: entry for entry in diff["coverage_changes"]}
            for check in ("workflows", "event_classes"):
                self.assertEqual(changes[check]["from"], changes[check]["to"])
                self.assertEqual([entry["event"]["name"] for entry in changes[check]["lost"]], [lost])
                self.assertEqual([entry["event"]["name"] for entry in changes[check]["recovered"]], [recovered])
                entries = [entry for entry in diff["inconclusive"] if entry["finding"]["check"] == check]
                self.assertEqual({entry["direction"]: entry["coverage"]["input"]["event"]["name"]
                                  for entry in entries}, dict(new=recovered, disappeared=lost))

        event_class.write_text("<?php function {")
        broken = analyze({first: "unusable", second: [listener("one")], sibling: [listener("sibling")]})
        for to, from_, direction in ((broken, swapped, "disappeared"), (swapped, broken, "new")):
            diff = json.loads(self.success(self.cli("history", str(to["run_id"]), str(from_["run_id"]))))
            self.assertEqual(diff["total"], dict(new=0, disappeared=0, unchanged=2, inconclusive=2))
            for entry in diff["inconclusive"]:
                self.assertEqual((entry["direction"], entry["coverage"]["run_id"],
                                  entry["coverage"]["reason"], entry["finding"]["locator"]["path"]),
                                 (direction, broken["run_id"], "php_parse_error", "src/Listeners.php"))

    def test_history_comparison_accounts_for_losses_beyond_diagnostic_samples(self):
        (self.root / "tree-id").unlink()
        router = self.root / "bin/console"
        router.write_text(router.read_text().replace("<?php\n", """<?php
if ($argv[1] === 'debug:router') { echo '{}'; exit; }
""", 1))
        (self.root / "src/Router.php").write_text(
            r"<?php namespace Symfony\Component\Routing\Generator;"
            "interface UrlGeneratorInterface { public function generate(string $name): string; }"
        )
        for number in range(51):
            (self.root / f"src/A{number:02}.php").write_text("<?php function {")
        first = self.root / "src/Z1.php"
        second = self.root / "src/Z2.php"
        reference = r"<?php function %s(\Symfony\Component\Routing\Generator\UrlGeneratorInterface $router) { $router->generate('%s'); }"

        def analyze(unread, read):
            unread.write_text("<?php function {")
            read.write_text(reference % (read.stem, read.stem))
            return json.loads(self.success(self.cli("analyze")))

        before = analyze(first, second)
        after = analyze(second, first)
        diff = json.loads(self.success(self.cli("history", "--diff")))
        self.assertEqual((diff["from"]["run_id"], diff["to"]["run_id"]), (before["run_id"], after["run_id"]))
        self.assertEqual(diff["total"], dict(new=0, disappeared=0, unchanged=0, inconclusive=2))
        routes = next(entry for entry in diff["coverage_changes"] if entry["check"] == "routes")
        self.assertEqual(routes["from"], routes["to"])
        self.assertEqual([entry["locator"]["path"] for entry in routes["recovered"]], ["src/Z1.php"])
        self.assertEqual([entry["locator"]["path"] for entry in routes["lost"]], ["src/Z2.php"])

    def test_history_ids_are_project_wide(self):
        # Two concurrent standalone selections, with no daemon or settings involved.
        (self.root / "tree-id").unlink()
        (self.root / "block").touch()
        with ThreadPoolExecutor(max_workers=1) as pool:
            slow = pool.submit(self.cli, "analyze")
            try:
                self.wait_for((self.root / "entered").exists)
                fast = self.cli("analyze", "--console", "php -d memory_limit=-1 bin/console",
                                env=dict(self.environment, FIXTURE_SKIP_BLOCK="1"))
                fast_id = json.loads(self.success(fast))["run_id"]
            finally:
                (self.root / "release").touch()
            slow_id = json.loads(self.success(slow.result()))["run_id"]
        self.assertEqual((fast_id, slow_id), (1, 2))

        def time_at(run_id):
            return json.loads(self.success(self.cli("history", str(run_id))))["metadata"]["time"]

        self.assertLess(time_at(slow_id), time_at(fast_id))

    def test_template_query_after_analyze_and_an_edit(self):
        # The real Git finds the changed files.
        root = self.directory / "repository"
        shutil.copytree(FIXTURE, root, symlinks=True, ignore=shutil.ignore_patterns("var"))
        environment = dict(self.environment, PATH=os.environ["PATH"])
        for command in (("init", "--quiet"), ("add", "."),
                        ("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                         "-c", "core.hooksPath=/dev/null", "commit", "--quiet", "--no-gpg-sign", "-m", "Fixture")):
            subprocess.run(["git", *command], cwd=root, env=environment, check=True)
        self.addCleanup(self.stop, root)
        query = ("usages", "template:pages/contact.html.twig")

        def answer(*options):
            return json.loads(self.success(self.cli(*query, *options, root=root, env=environment)))

        self.success(self.cli("analyze", root=root, env=environment))
        before = answer()
        self.assertNotIn("changed_files", before)
        (root / "src/Report.php").write_text(
            "<?php namespace Fixture; final class Report {\n"
            "function name(): string { return 'pages/contact.html.twig'; } }\n"
        )
        self.assertEqual(answer(), dict(before, changed_files=1))
        self.assertEqual(answer("--standalone")["total"], before["total"] + 1)

    def test_php_target(self):
        # Before PHP 8.1, a named argument after an unpacked one is an error.
        (self.root / "src/Versioned.php").write_text(
            "<?php namespace Symfony\\Contracts\\EventDispatcher;\n"
            "interface EventDispatcherInterface"
            " { public function dispatch(object $event, ?string $eventName = null): object; }\n"
            "function versioned(EventDispatcherInterface $dispatcher): void"
            " { $dispatcher->dispatch(...[new \\stdClass()], eventName: 'fixture.versioned'); }\n"
        )
        query = ("usages", "event:fixture.versioned", "--diagnostics")
        self.success(self.cli(
            "analyze", "--php-version=8.0", "--console=php bin/console", "--save-config",
        ))
        settings, = (self.home / ".config/symgraph").iterdir()
        self.assertEqual(json.loads(settings.read_text()), {"console": "php bin/console"})
        self.assertIn(b"unknown subject", self.cli(*query).stderr)
        self.assertEqual(self.success(self.cli("rebuild")), b"")
        answer = self.cli(*query)
        self.assertEqual(self.diagnostics(answer)["cache_outcome"], "hit")
        self.assertEqual(json.loads(answer.stdout)["total"], 1)
        implicit = json.loads(self.success(self.cli("analyze")))
        self.assertEqual(implicit["php_version"], "8.6.0")

    def test_queries_use_the_snapshot_of_analyze(self):
        # The daemon of the fixture copy finds the fake Git tree.
        root = self.directory / "it's $HOME"
        shutil.copytree(FIXTURE, root, symlinks=True, ignore=shutil.ignore_patterns("var"))
        self.write_tree(root, "a")
        selection = ("--project", root.name, "--console", """sh -c 'exec php "$0" "$@"' bin/console""")
        self.addCleanup(lambda: self.success(self.cli("daemon", "stop", *selection, root=self.directory)))

        def cli(*args, **expected):
            result = self.cli(*args, *selection, "--diagnostics", root=self.directory)
            self.assertLessEqual(expected.items(), self.diagnostics(result).items(), args)
            return json.loads(result.stdout) if result.stdout else None

        def suggested(result, *, explicit=True, no_config=False, **expected):
            """Runs each suggested command as it stands."""
            answers = {}
            for entry in result["suggestions"]:
                words = shlex.split(entry["command"])
                self.assertEqual("--console" in words, explicit)
                self.assertEqual("--no-config" in words, no_config)
                self.assertNotIn("--save-config", words)
                self.assertEqual("--standalone" in words, expected["execution_mode"] == "standalone")
                run = subprocess.run(["sh", "-c", f"{entry['command']} --json --diagnostics"], cwd=self.directory,
                                     env=self.environment, capture_output=True)
                self.assertLessEqual(expected.items(), self.diagnostics(run).items(), entry["command"])
                answers[entry["reason"]] = json.loads(run.stdout)
            return answers

        built = {"execution_mode": "daemon", "cache_outcome": "built"}
        hit = {"execution_mode": "daemon", "cache_outcome": "hit"}
        cli("usages", SAVE, reason="started", **built)
        home = cli("usages", "template:pages/home.html.twig", **hit)
        self.assertEqual(home["total"], 1)

        report = cli("analyze", "--php-version", "8.5", reason="restarted", **built)
        self.assertEqual([(entry["check"], entry["reason"], entry["count"]) for entry in report["suggestions"]],
                         [("event_classes", "event_class_not_constructed", 1)])

        # Edits that are not committed: a template that only a vendor template names, a second
        # unused template that names an unused one, and a method without a route with its caller.
        content = "email/zurb_2/notification/content_markdown.html.twig"
        target = root / "templates" / content
        target.parent.mkdir(parents=True)
        target.write_text("")
        (root / "templates/archive/table.html.twig").write_text("{{ include('archive/row.html.twig') }}")
        (root / "src/Report.php").write_text(
            "<?php namespace Fixture; final class Report {\n"
            "function name(): string { return 'pages/contact.html.twig'; }\n"
            "function send(): string { $this->broken(); return $this->name(); }\n"
            "function broken(): int { return \\MissingHintClass::VALUE; } }\n"
        )
        self.assertNotEqual(self.cli("usages", r"Fixture\Report::name", *selection, root=self.directory).returncode, 0)
        edited = cli("analyze", "--save-config", reason="restarted", **built)
        self.assertEqual(edited["checks"][-1]["examined"], report["checks"][-1]["examined"] + 2)
        self.assertEqual([(entry["check"], entry["reason"], entry["count"]) for entry in edited["suggestions"]],
                         [("templates", "template_used_only_by_unused", 1),
                          ("event_classes", "event_class_not_constructed", 1),
                          ("certain_errors", "non-existent-class-like", 1)])
        answers = suggested(edited, **hit)
        event = answers["event_class_not_constructed"]
        self.assertEqual((event["subject"]["kind"], event["subject"]["name"]), ("class", DROPPED))
        self.assertIn(DROPPED_REFERENCE,
                      [(entry["relation"], entry["source"]["name"]) for entry in event["occurrences"]])
        row = answers["template_used_only_by_unused"]
        callers = answers["non-existent-class-like"]["occurrences"]
        self.assertEqual([(entry["relation"], entry["source"]["name"]) for entry in callers],
                         [("calls", r"Fixture\Report::send")])
        self.assertEqual(row["subject"]["name"], "templates/archive/row.html.twig")
        self.assertEqual([entry["locator"]["path"] for entry in row["templates"]],
                         ["templates/archive/list.html.twig", "templates/archive/table.html.twig"])
        self.assertEqual(cli("usages", r"Fixture\Report::name", **hit)["total"], 1)
        for options, mode in (((), hit), (("--standalone",), {"execution_mode": "standalone"})):
            with self.subTest(options=options):
                markdown = cli("usages", f"template:{content}", *options, **mode)
                body = "vendor/symfony/twig-bridge/Resources/views/Email/zurb_2/notification/body.html.twig"
                self.assertIn(("loading_site", body),
                              [(place["group"], place["locator"]["path"]) for place in markdown["places"]])
                above = suggested(markdown, **mode)["vendor_template"]
                self.assertEqual(above["subject"], {"kind": "template", "name": body})
                self.assertIn("vendor/symfony/twig-bridge/Mime/NotificationEmail.php",
                              [place["locator"]["path"] for place in above["places"]])

                contact = cli("usages", "template:pages/contact.html.twig", *options, **mode)
                self.assertIn(("named", r"Fixture\Report::name"),
                              [(place["group"], place["source"]["name"]) for place in contact["places"]])
                callers = suggested(contact, **mode)["method_without_route"]
                self.assertEqual([entry["source"]["name"] for entry in callers["occurrences"]],
                                 [r"Fixture\Report::send"])

        implicit = self.cli("analyze", *selection[:2], "--diagnostics", root=self.directory)
        self.assertEqual(self.diagnostics(implicit)["reason"], "restarted")
        self.assertNotIn(selection[-1].encode(), implicit.stdout + implicit.stderr)
        self.assertEqual(suggested(json.loads(implicit.stdout), explicit=False, **hit)
                         ["template_used_only_by_unused"], row)

        # A bypassed template query must produce a runnable suggestion even with an invalid saved value.
        settings, = (self.home / ".config/symgraph").iterdir()
        saved = settings.read_bytes()
        settings.write_bytes(b"invalid settings")
        bypassed = self.cli("usages", "template:pages/contact.html.twig", *selection[:2],
                            "--standalone", "--no-config", root=self.directory)
        callers = suggested(json.loads(self.success(bypassed)), explicit=False, no_config=True,
                            execution_mode="standalone")["method_without_route"]
        self.assertEqual([entry["source"]["name"] for entry in callers["occurrences"]],
                         [r"Fixture\Report::send"])
        settings.write_bytes(saved)

        # The process without a daemon gives the same output, suggested commands included.
        contact = cli("usages", "template:pages/contact.html.twig", **hit)
        endpoint = self.daemon_endpoint(root)
        (root / "tree-id").unlink()
        fallback = {"execution_mode": "standalone", "reason": "git_tree_unavailable"}
        self.assertEqual(cli("usages", "template:pages/contact.html.twig", **fallback), contact)
        standalone = cli("analyze", **fallback)
        saved_id = edited["run_id"]
        self.assertGreater(standalone["run_id"], saved_id)
        self.assertEqual(standalone, dict(edited, run_id=standalone["run_id"]))

        # Without a usable daemon, the suggested commands do not need one either.
        self.write_tree(root, "a")
        self.success(self.cli("daemon", "stop", *selection, root=self.directory))
        endpoint.mkdir()
        try:
            report = cli("analyze", execution_mode="standalone", reason="daemon_unavailable")
            self.assertEqual(report["findings"], edited["findings"])
            self.assertTrue(suggested(report, execution_mode="standalone"))
        finally:
            endpoint.rmdir()

        # Replay the daemon report after draining it and making extraction unavailable.
        (root / "bin/console").unlink()
        replay = self.cli("history", str(saved_id), "--project", root.name, root=self.directory)
        saved_report = json.loads(self.success(replay))
        self.assertEqual(saved_report.pop("project"), str(root))
        metadata = saved_report.pop("metadata")
        self.assertEqual(metadata["php_version"], edited["php_version"])
        self.assertIsNone(metadata["branch"])
        self.assertIsNone(metadata["commit"])
        self.assertIsNone(metadata["dirty"])
        self.assertEqual(saved_report, edited)

    def test_isolation_and_git_fallback(self):
        other = self.project("other")
        self.write_source(other, 2)
        self.assertEqual(self.count(self.callers()), 1)
        self.assertEqual(self.count(self.callers(root=other)), 2)
        path_without_git = self.directory / "without-git"
        path_without_git.mkdir()
        (path_without_git / "php").symlink_to(shutil.which("php"))
        missing_git = self.callers(
            "--diagnostics", env=dict(os.environ, PATH=str(path_without_git)),
        )
        self.assertEqual(self.diagnostics(missing_git)["reason"], "git_tree_unavailable")
        self.assertEqual(json.loads(missing_git.stdout)["total"], 1)
        (self.root / "tree-id").rename(self.root / "saved-tree-id")
        result = self.callers("--diagnostics")
        self.assertEqual(self.diagnostics(result)["reason"], "git_tree_unavailable")
        self.assertEqual(self.diagnostics(result)["execution_mode"], "standalone")
        exhausted = self.callers("--offset=1")
        self.assertEqual(
            json.loads(self.success(exhausted)), dict(json.loads(result.stdout), occurrences=[])
        )
        rebuild = self.cli("rebuild")
        self.assertNotEqual(rebuild.returncode, 0)
        self.assertEqual(rebuild.stdout, b"")
        self.assertIn(b"Git tree unavailable", rebuild.stderr)
        self.assertEqual(self.diagnostics(self.cli("daemon", "stop", "--diagnostics"))
                         ["daemon_status"], "stopped")
        self.assertEqual(self.diagnostics(self.cli("daemon", "stop", "--diagnostics"))
                         ["daemon_status"], "absent")
        self.assertEqual(self.diagnostics(self.callers("--diagnostics", root=other))
                         ["cache_outcome"], "hit")

    def test_portable_selection(self):
        parent = self.directory / "checkout"
        parent.mkdir()
        (parent / "tree-id").write_text("b" * 40 + "\n")
        root = self.project("checkout/application")
        (parent / "alias").symlink_to(root, target_is_directory=True)
        selection = ("--project", "application")
        alias = "--project=alias"
        script = root / "bin/custom console"
        script.write_text((root / "bin/console").read_text())
        php_script = "--console='bin/custom console'"

        def stop(*options):
            return self.diagnostics(self.cli(
                "daemon", "stop", *options, "--diagnostics", root=parent,
            ))["daemon_status"]

        self.addCleanup(stop, *selection, php_script)
        self.addCleanup(stop, *selection)
        env = dict(self.environment, GIT_DIR=str(parent), GIT_WORK_TREE=str(parent))
        default = self.callers(*selection, "--diagnostics", root=parent, env=env)
        self.assertEqual(self.diagnostics(default)["reason"], "started")
        self.assertEqual(json.loads(default.stdout)["total"], 1)
        equivalent = self.callers(alias, "--console=php 'bin/console'", "--diagnostics", root=parent)
        self.assertEqual(self.diagnostics(equivalent)["cache_outcome"], "hit")

        self.write_source(root, 2)
        custom = self.callers(alias, php_script, "--diagnostics", root=parent)
        self.assertEqual(self.diagnostics(custom)["reason"], "started")
        self.assertEqual(json.loads(custom.stdout)["total"], 2)
        self.write_source(root, 3)
        explicit = ("--console", "php \"bin/custom console\"")
        hit = self.callers(*selection, *explicit, "--diagnostics", root=parent)
        self.assertEqual(self.diagnostics(hit)["cache_outcome"], "hit")
        self.assertEqual(json.loads(hit.stdout)["total"], 2)
        self.assertEqual(self.success(self.cli("rebuild", alias, *explicit, root=parent)), b"")
        self.assertEqual(self.count(self.callers(*selection, php_script, root=parent)), 3)
        self.assertEqual(self.count(self.callers(*selection, root=parent)), 1)

        script.unlink()
        self.assertEqual(stop(alias, php_script), "stopped")
        self.assertEqual(stop(alias, php_script), "absent")
        self.assertEqual(self.count(self.callers(*selection, root=parent)), 1)

    def test_selected_console_exports(self):
        wrapper = self.root / "bin/wrapper with spaces"
        wrapper.write_text("""#!/usr/bin/env php
<?php
file_put_contents('exports', json_encode([getcwd(), array_slice($argv, 1)]) . PHP_EOL, FILE_APPEND);
$argv = array_merge([$argv[0]], array_slice($argv, 4));
if ($argv[1] === 'debug:container') {
    echo json_encode(['definitions' => ['fixture.service' => [
        'factory_service' => 'fixture.factory', 'factory_method' => 'create'
    ]], 'aliases' => [], 'services' => []]);
    exit;
}
require 'bin/console';
""")
        wrapper.chmod(0o700)
        command = "'./bin/wrapper with spaces' 'literal path' '$HOME' '$(touch marker)'"
        (self.root / "tree-id").unlink()
        prefix = ("--project", self.root.name, "--console", command)
        self.addCleanup(lambda: self.success(self.cli(
            "daemon", "stop", *prefix, root=self.directory,
        )))
        self.assertEqual(self.count(self.callers(
            *prefix, "--standalone", "--save-config", root=self.directory,
        )), 1)
        settings, = (self.home / ".config/symgraph").iterdir()
        self.assertEqual(json.loads(settings.read_bytes()), {"console": command})
        fallback = self.callers(*prefix[:2], "--diagnostics", root=self.directory)
        self.assertEqual(self.diagnostics(fallback)["reason"], "git_tree_unavailable")

        self.write_tree(self.root, "a")
        # The tree disappears for the client of the new daemon, then for the daemon itself.
        for successes in (2, 3):
            (self.root / "fail-recheck").write_text(f"{successes}\n")
            recheck_fallback = self.callers(*prefix, "--diagnostics", root=self.directory)
            self.assertEqual(self.diagnostics(recheck_fallback)["reason"], "git_tree_unavailable")
            self.assertEqual(self.diagnostics(self.cli(
                "daemon", "stop", *prefix, "--diagnostics", root=self.directory,
            ))["daemon_status"], "stopped")

        (self.root / "fail-recheck").unlink()
        daemon = self.callers(*prefix, "--diagnostics", root=self.directory)
        self.assertEqual(self.diagnostics(daemon)["reason"], "started")
        self.assertEqual(fallback.stdout, recheck_fallback.stdout)
        self.assertEqual(fallback.stdout, daemon.stdout)
        products = self.cli("usages", "service:fixture.factory", *prefix, root=self.directory)
        creation, = json.loads(self.success(products))["occurrences"]
        self.assertEqual(creation["relation"], "created_by")
        self.assertEqual(creation["source"]["name"], "fixture.service")
        exports = [
            [str(self.root), ["literal path", "$HOME", "$(touch marker)", label,
                              "--env=dev", "--format=json", *options, "--no-interaction", "--no-ansi"]]
            for label, options in (("debug:container", []), ("debug:container", ["--show-hidden"]),
                                   ("debug:event-dispatcher", []), ("debug:router", ["--show-aliases"]))
        ]
        self.assertEqual([json.loads(line) for line in (self.root / "exports").read_text().splitlines()],
                         exports * 5)
        self.assertFalse((self.root / "marker").exists())
        for private in (command, str(self.root)):
            self.assertNotIn(private.encode(), fallback.stdout + fallback.stderr)

    def test_console_script_interpreter(self):
        script = self.root / "bin/launcher"
        for shebang, body in (
            ("#!/bin/sh", 'exec php bin/console "$@"\n'),
            ("#!/usr/bin/env -S php -d memory_limit=-1", "<?php require 'bin/console';\n"),
        ):
            with self.subTest(shebang=shebang):
                script.write_text(f"{shebang}\n{body}")
                # Only a script for another interpreter is executed directly.
                script.chmod(0o700 if shebang == "#!/bin/sh" else 0o600)
                result = self.callers("--console=./bin/launcher", "--standalone")
                self.assertEqual(self.count(result), 1)

    def test_invalid_selection(self):
        for options, error in (
            (("--project=",), b"empty --project"),
            (("--project", "--diagnostics"), b"missing or empty --project"),
            (("--project", ".", "--project=."), b"duplicate --project"),
            (("--project", "missing"), b"application root unavailable"),
            (("--project", "composer.json"), b"application root unavailable"),
            (("--console",), b"missing or empty --console"),
            (("--console=",), b"empty --console"),
            (("--console=php", "--console", "php"), b"duplicate --console"),
            (("--console='",), b"invalid --console"),
            (("--console=   ",), b"invalid --console"),
            (("--console='' php",), b"invalid --console"),
            (("--project=missing", "--console='"), b"invalid --console"),
            (("--project=missing", "--save-config"), b"requires explicit --console"),
            (("--no-config", "--no-config"), b"duplicate --no-config"),
            (("--save-config", "--save-config"), b"duplicate --save-config"),
        ):
            with self.subTest(options=options):
                result = self.cli("usages", SAVE, *options)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, b"")
                self.assertIn(error, result.stderr)
        for value in ("0", "-1", "+1", "bad", "18446744073709551616"):
            with self.subTest(value=value):
                result = self.cli("history", value, "--project=missing")
                self.assertEqual((result.returncode, result.stdout), (1, b""))
                self.assertIn(b"positive decimal integer", result.stderr)
        self.assertIn(b"Usage: symgraph history", self.success(
            self.cli("history", "bad", "--project=missing", "--help")))
        result = self.cli("daemon", "stop", "--standalone", "--project=missing")
        self.assertIn(b"query options", result.stderr)
        for command in (("usages", SAVE), ("rebuild",), ("daemon", "stop")):
            result = self.cli(*command, "--php-version=8.5", "--project=missing")
            self.assertIn(b"only accepted by analyze", result.stderr)

    def test_saved_console_selection(self):
        alias = self.directory / "alias"
        alias.symlink_to(self.root, target_is_directory=True)
        other = self.project("other")
        script = self.root / "bin/saved console"
        script.write_text((self.root / "bin/console").read_text())
        command = "'bin/saved console'"
        config = self.home / ".config/symgraph"
        self.addCleanup(lambda: self.success(self.cli("daemon", "stop", "--console", command)))

        default = self.callers("--diagnostics")
        self.assertEqual(self.diagnostics(default)["reason"], "started")
        self.assertFalse(config.exists())
        legacy_key = self.daemon_endpoint().parent.name.rsplit("-", 1)[-1]
        self.write_source(self.root, 2)
        explicit = self.callers("--console", command, "--diagnostics")
        self.assertEqual(self.diagnostics(explicit)["reason"], "started")
        self.assertEqual(json.loads(explicit.stdout)["total"], 2)

        save = self.callers("--project", str(alias), "--console", command, "--save-config", "--diagnostics")
        self.assertEqual(self.diagnostics(save)["cache_outcome"], "hit")
        settings, = config.iterdir()
        self.assertEqual(len(settings.stem), 64)
        self.assertTrue(settings.stem.startswith(legacy_key))
        self.assertEqual(settings.suffix, ".json")
        self.assertEqual(stat.S_IMODE(settings.stat().st_mode), 0o600)
        self.assertEqual(json.loads(settings.read_bytes()), {"console": command})
        self.assertEqual(self.count(self.callers()), 2)
        self.assertEqual(self.count(self.callers(root=other)), 1)
        self.assertEqual(self.count(self.callers("--no-config")), 1)
        self.assertEqual(self.count(self.callers("--console=php bin/console")), 1)

        self.write_source(self.root, 3)
        self.assertEqual(self.count(self.callers("--standalone")), 3)
        (self.root / "tree-id").unlink()
        fallback = self.callers("--diagnostics")
        self.assertEqual(self.diagnostics(fallback)["reason"], "git_tree_unavailable")
        self.assertEqual(json.loads(fallback.stdout)["total"], 3)
        rebuild = self.cli("rebuild", "--console=php bin/console", "--save-config")
        self.assertNotEqual(rebuild.returncode, 0)
        self.assertEqual(json.loads(settings.read_bytes()), {"console": command})
        for expected in ("stopped", "absent"):
            stopped = self.cli("daemon", "stop", "--diagnostics")
            self.assertEqual(self.diagnostics(stopped)["daemon_status"], expected)

        self.success(self.cli("daemon", "stop", "--no-config", "--save-config", "--console=php bin/console"))
        self.assertEqual(list(config.iterdir()), [settings])
        self.assertEqual(json.loads(settings.read_bytes()), {"console": "php bin/console"})

    def test_saved_console_rejects_unsafe_input_and_failed_publication(self):
        # Establish the project key through a real standalone save.
        command = "php 'bin/console'"
        self.assertEqual(self.count(self.callers("--standalone", "--save-config", "--console", command)), 1)
        config = self.home / ".config/symgraph"
        settings, = config.iterdir()
        for data, mode in (
            (b'{SYNTHETIC_PRIVATE_CONSOLE_VALUE', 0o600),
            (br'{"console":"\u0000SYNTHETIC_PRIVATE_CONSOLE_VALUE"}', 0o600),
            (json.dumps({"console": "php bin/console"}).encode(), 0o622),
        ):
            with self.subTest(data=data, mode=mode):
                settings.write_bytes(data)
                settings.chmod(mode)
                result = self.callers("--standalone")
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, b"")
                self.assertEqual(result.stderr, b"cannot load saved Console command\n")
                self.assertEqual(self.count(self.callers("--standalone", "--no-config")), 1)
                self.assertEqual(self.count(self.callers("--standalone", "--console", command)), 1)
        settings.unlink()
        target = self.home / "target.json"
        target.write_text(json.dumps({"console": command}))
        for kind in ("symlink", "fifo", "directory"):
            with self.subTest(kind=kind):
                if kind == "symlink":
                    settings.symlink_to(target)
                elif kind == "fifo":
                    os.mkfifo(settings)
                else:
                    settings.mkdir()
                self.assertEqual(self.callers("--standalone").stderr, b"cannot load saved Console command\n")
                if kind != "directory":
                    settings.unlink()
        failed_save = self.callers("--standalone", "--save-config", "--console", command)
        self.assertNotEqual(failed_save.returncode, 0)
        self.assertEqual(json.loads(failed_save.stdout)["total"], 1)
        self.assertEqual(failed_save.stderr, b"cannot save Console command\n")
        self.assertEqual(list(config.iterdir()), [settings])
        self.assertTrue(settings.is_dir())

        settings.rmdir()
        settings.write_text(json.dumps({"console": command}))
        settings.chmod(0o600)
        previous = settings.read_bytes()
        # A successful query can fail to deliver its result before saving.
        with open("/dev/full", "wb") as full:
            failed_output = subprocess.run(
                [self.binary, "--json", "--standalone", "--save-config", "--console=php bin/console",
                 "usages", SAVE],
                cwd=self.root, env=self.environment, stdout=full, stderr=subprocess.PIPE, timeout=25,
            )
        self.assertNotEqual(failed_output.returncode, 0)
        self.assertEqual(failed_output.stderr, b"cannot write query result\n")
        self.assertEqual(settings.read_bytes(), previous)

        for home in (None, "relative", str(self.home / "missing"), str(target)):
            env = dict(self.environment)
            if home is None:
                del env["HOME"]
            else:
                env["HOME"] = home
            self.assertEqual(self.count(self.callers("--standalone", env=env)), 1)

    def test_concurrent_start_and_stale_socket(self):
        with ThreadPoolExecutor(max_workers=4) as pool:
            results = list(pool.map(lambda _: self.callers("--diagnostics"), range(4)))
        diagnostics = [self.diagnostics(result) for result in results]
        self.assertEqual(sum(item.get("reason") == "started" for item in diagnostics), 1)
        self.assertEqual(sum(item["cache_outcome"] == "built" for item in diagnostics), 1)
        self.assertTrue(all(result.stdout == results[0].stdout for result in results))
        endpoint = self.wait_for(self.daemon_endpoint)
        self.stop(self.root)
        with socket.socket(socket.AF_UNIX) as stale:
            stale.bind(str(endpoint))
        self.assertEqual(self.diagnostics(self.callers("--diagnostics"))["reason"], "started")

    def test_protocol_mismatch(self):
        self.success(self.callers())
        endpoint = self.wait_for(self.daemon_endpoint)
        identity = self.identity(endpoint)
        identity["version"] += 1
        self.stop(self.root)

        def old_protocol(listener, owner):
            with listener.accept()[0] as stream:
                with stream.makefile("rb") as reader:
                    size, = struct.unpack(">I", reader.read(4))
                    self.assertEqual(json.loads(reader.read(size)), "Identify")
                self.exchange(stream, identity)
            with listener.accept()[0] as stream:
                with stream.makefile("rb") as reader:
                    size, = struct.unpack(">I", reader.read(4))
                    self.assertEqual(json.loads(reader.read(size)), "Drain")
                listener.close()
                endpoint.unlink()
                fcntl.flock(owner, fcntl.LOCK_UN)
                self.exchange(stream, None)

        with (endpoint.with_name("owner.lock").open("rb") as owner,
              socket.socket(socket.AF_UNIX) as listener,
              ThreadPoolExecutor(max_workers=1) as pool):
            fcntl.flock(owner, fcntl.LOCK_EX)
            listener.settimeout(10)
            listener.bind(str(endpoint))
            listener.listen()
            old = pool.submit(old_protocol, listener, owner)
            result = self.callers("--diagnostics")
            old.result(timeout=10)
            self.assertEqual(self.diagnostics(result)["reason"], "restarted")
            self.assertEqual(self.identity(endpoint)["build"], identity["build"])

    def test_build_replacement_drains_and_rejects_delayed_old_client(self):
        self.success(self.callers())
        endpoint = self.wait_for(self.daemon_endpoint)
        build = self.identity(endpoint)["build"].encode()
        self.stop(self.root)

        # Make an installed executable with a different embedded build identity.
        # The same framing and application code are used by both real daemons.
        installed = self.directory / "symgraph"
        original = self.binary.read_bytes()
        self.assertIn(build, original)
        other_build = (b"1" if build[:1] == b"0" else b"0") + build[1:]
        installed.write_bytes(original.replace(build, other_build))
        installed.chmod(0o700)

        old_environment = dict(self.environment, FIXTURE_DELAY_GIT="1")

        (self.root / "block").touch()
        with ThreadPoolExecutor(max_workers=5) as pool:
            try:
                active = pool.submit(self.callers, binary=installed)
                self.wait_for((self.root / "entered").exists)
                self.assertEqual(self.identity(endpoint)["build"].encode(), other_build)
                delayed = pool.submit(self.callers, binary=installed, env=old_environment)
                self.wait_for((self.root / "delayed").is_dir)

                replacement = self.directory / "replacement"
                shutil.copy2(self.binary, replacement)
                replacement.replace(installed)
                clients = [pool.submit(self.callers, "--diagnostics", binary=installed)
                           for _ in range(3)]
                self.wait_for(lambda: self.refuses_connections(endpoint))
                self.assertFalse(active.done())
                self.assertTrue(all(not client.done() for client in clients))
                (self.root / "release").touch()
                self.assertEqual(self.count(active.result()), 1)
                results = [self.diagnostics(client.result()) for client in clients]
                self.assertEqual(sum(item.get("reason") == "restarted" for item in results), 1)
                self.assertEqual(sum(item["cache_outcome"] == "built" for item in results), 1)
                (self.root / "continue").touch()
                rejected = delayed.result()
                self.assertNotEqual(rejected.returncode, 0)
                self.assertEqual(rejected.stdout, b"")
                self.assertIn(b"installed executable changed", rejected.stderr)
                self.assertEqual(self.identity(endpoint)["build"].encode(), build)
                self.assertEqual(self.diagnostics(self.callers("--diagnostics", binary=installed))
                                 ["cache_outcome"], "hit")
            finally:
                (self.root / "release").touch()
                (self.root / "continue").touch()

    def test_environment_refresh(self):
        def environment(value):
            return dict(self.environment, FIXTURE_CLASS=value)

        def service(value):
            result = self.cli("dependencies", "service:fixture.service", env=environment(value))
            binding, = json.loads(self.success(result))["occurrences"]
            return names(binding)

        self.assertEqual(service(r"Fixture\Store"), {r"Fixture\Store"})
        self.stop(self.root)
        self.assertEqual(service(r"Fixture\Other"), {r"Fixture\Other"})
        self.assertEqual(service(r"Fixture\Third"), {r"Fixture\Other"})
        self.success(self.cli("analyze", env=environment(r"Fixture\Third")))
        self.assertEqual(service(r"Fixture\Store"), {r"Fixture\Third"})


def shard(text):
    """Parse I/N, the I-th of N shards."""
    index, count = (int(part) for part in text.split("/"))
    if not 1 <= index <= count:
        raise ValueError(text)
    return index, count


def shard_tests(index, count):
    """Name every COUNT-th discovered test, so that each test is in exactly one shard."""
    suites = unittest.defaultTestLoader.loadTestsFromModule(sys.modules[__name__])
    tests = [test.id().removeprefix(f"{__name__}.") for suite in suites for test in suite]
    return tests[index - 1::count]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=lambda value: Path(value).resolve())
    parser.add_argument("--shard", type=shard, metavar="I/N", help="run only the I-th of N shards")
    parser.add_argument('tests', nargs='*', help='optional unittest test names')
    arguments = parser.parse_args()
    if arguments.shard:
        if arguments.tests:
            parser.error("--shard does not accept test names")
        arguments.tests = shard_tests(*arguments.shard)
        if not arguments.tests:
            parser.error("the shard has no tests")
    Acceptance.binary = arguments.binary
    DaemonAcceptance.binary = Acceptance.binary
    with TemporaryDirectory() as home:
        os.environ["HOME"] = home
        unittest.main(argv=[__file__, *arguments.tests])
