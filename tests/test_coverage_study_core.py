import base64
import copy
import dataclasses
import hashlib
import json
import os
import subprocess
import tempfile
import unittest
import uuid
from pathlib import Path

from scripts import coverage_study_core as core


def canonical(value):
    return json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode("utf-8")


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


STAGE = str(uuid.UUID(int=101))
OLD_STAGE = str(uuid.UUID(int=100))
DEV_STAGE = str(uuid.UUID(int=99))
SOURCE_REVISION = "a" * 40
TASKS = tuple([f"research-{i}" for i in range(1, 9)] + [f"navigation-{i}" for i in range(1, 6)])
NAV_SKIPS = (None, None, None, None, None)


def make_fixture(*, stage_uuid=STAGE, stage_kind="development", navigation_skips=NAV_SKIPS):
    tasks = TASKS
    coverage_source = b"pinned coverage source bytes"
    production_source = b"pinned production rerank bytes"
    dependency_lock = b"pinned dependency closure bytes"
    source_pins = {
        "coverage_source": digest(coverage_source),
        "production_rerank_source": digest(production_source),
        "dependency_lock": digest(dependency_lock),
    }
    source_closure = canonical(
        {
            "schema": "coverage-study-qualified-source-closure/1",
            "source_revision": SOURCE_REVISION,
            "material_pins": source_pins,
        }
    )
    protocol = b"frozen protocol bytes"
    research_tasks = []
    for task_index in range(1, 9):
        candidates = [
            {
                "id": f"c{task_index:02d}-{card_index:03d}",
                "title": f"Title {task_index}-{card_index}",
                "url": f"https://example.test/{task_index}/{card_index}",
                "snippet": f"Synthetic card {task_index}-{card_index}",
            }
            for card_index in range(41 if task_index <= 4 else 20)
        ]
        task = {
            "task_id": f"research-{task_index}",
            "query": f"synthetic query {task_index}",
            "purpose": f"synthetic purpose {task_index}",
            "facets": [
                {"id": "facet-a", "description": "Synthetic facet A"},
                {"id": "facet-b", "description": "Synthetic facet B"},
            ],
            "candidates": candidates,
            "incumbent_order": [candidate["id"] for candidate in candidates],
        }
        compiled = core.coverage.compile_request(
            query=task["query"],
            purpose=task["purpose"],
            facets=task["facets"],
            candidates=task["candidates"],
            incumbent_order=task["incumbent_order"],
        )
        task["compiled_request_sha256"] = digest(compiled.body)
        research_tasks.append(task)
    navigation_tasks = [
        {
            "task_id": f"navigation-{task_index}",
            "query": f"synthetic navigation query {task_index}",
            "target_candidate_id": f"target-{task_index}",
            "pool_ids": [f"target-{task_index}", f"other-{task_index}"],
            "w0_order": [f"target-{task_index}", f"other-{task_index}"],
        }
        for task_index in range(1, 6)
    ]
    input_manifest = canonical(
        {
            "schema": core.INPUT_SCHEMA,
            "stage_uuid": stage_uuid,
            "research_tasks": research_tasks,
            "navigation_tasks": navigation_tasks,
        }
    )
    source_capture = canonical({"schema": "coverage-source-capture-manifest/1", "stage_uuid": stage_uuid})
    references = canonical({"schema": "coverage-blind-reference-manifest/1", "stage_uuid": stage_uuid})
    answer_plan = canonical({"schema": "coverage-answer-assessment-plan/1", "stage_uuid": stage_uuid})
    acquisition_plan = canonical(
        {
            "schema": core.ACQUISITION_SCHEMA,
            "stage_uuid": stage_uuid,
            "tasks": [
                {
                    "task_id": task,
                    "engine_calls": {"wikipedia": 1, "arxiv": 1, "github": 0, "openalex": 0},
                }
                for task in tasks
            ],
        }
    )
    capture_plan = canonical(
        {
            "schema": core.CAPTURE_SCHEMA,
            "stage_uuid": stage_uuid,
            "tasks": [{"task_id": task, "scraper_calls": 1} for task in tasks],
            "health_calls": 1,
        }
    )
    materials = {
        "protocol": protocol,
        "qualified_source_closure": source_closure,
        "coverage_source": coverage_source,
        "production_rerank_source": production_source,
        "dependency_lock": dependency_lock,
        "task_input_manifest": input_manifest,
        "source_capture_manifest": source_capture,
        "reference_manifest": references,
        "answer_assessment_plan": answer_plan,
        "acquisition_plan": acquisition_plan,
        "capture_plan": capture_plan,
    }
    pins = {name: digest(raw) for name, raw in materials.items()}
    operations = core.selector_inventory(navigation_skips)
    registration = canonical(
        {
            "schema": core.REGISTRATION_SCHEMA,
            "stage_uuid": stage_uuid,
            "stage_kind": stage_kind,
            "source_revision": SOURCE_REVISION,
            "pins": pins,
            "operation_ids": [item.operation_id for item in operations],
            "navigation_skip_reasons": list(navigation_skips),
            "task_ids": list(tasks),
        }
    )
    args = {
        "registration_bytes": registration,
        "expected_registration_sha256": digest(registration),
        "expected_stage_uuid": stage_uuid,
        "forbidden_stage_uuids": (OLD_STAGE,),
        "expected_source_revision": SOURCE_REVISION,
        "observed_source_revision": SOURCE_REVISION,
        "materials": materials,
        "expected_pins": pins,
        "acquisition_plan_bytes": acquisition_plan,
        "capture_plan_bytes": capture_plan,
        "task_ids": tasks,
        "navigation_skip_reasons": navigation_skips,
    }
    return args, materials, pins, registration


def reseal_fixture(args, materials, *, nav_skips=NAV_SKIPS, stage_kind="development", stage_uuid=STAGE):
    pins = {name: digest(raw) for name, raw in materials.items()}
    ops = core.selector_inventory(nav_skips)
    registration = canonical(
        {
            "schema": core.REGISTRATION_SCHEMA,
            "stage_uuid": stage_uuid,
            "stage_kind": stage_kind,
            "source_revision": SOURCE_REVISION,
            "pins": pins,
            "operation_ids": [call.operation_id for call in ops],
            "navigation_skip_reasons": list(nav_skips),
            "task_ids": list(TASKS),
        }
    )
    args.update(
        registration_bytes=registration,
        expected_registration_sha256=digest(registration),
        materials=materials,
        expected_pins=pins,
        acquisition_plan_bytes=materials["acquisition_plan"],
        capture_plan_bytes=materials["capture_plan"],
        navigation_skip_reasons=nav_skips,
    )
    return args


def make_run(navigation_skips=NAV_SKIPS):
    args, *_ = make_fixture(navigation_skips=navigation_skips)
    prepared = core.preflight_stage(**args)
    return core.StudyRun(prepared), prepared.operation_ids


class RegistrationPreflightTests(unittest.TestCase):
    def test_registered_v2_companion_keeps_development_confirmation_closure_identical(self):
        root = Path(__file__).parents[1]
        evidence_dir = root / "docs/experiments/evidence/coverage-first-study"
        registered_dir = evidence_dir / "registered-2026-10-12-acquisition-v2"
        protocol_bytes = (registered_dir / "protocol.json").read_bytes()
        companion_bytes = (evidence_dir / "band-companion/development-contract.json").read_bytes()
        self.assertEqual(
            companion_bytes,
            (evidence_dir / "band-companion/confirmation-contract.json").read_bytes(),
        )
        companion_sha = digest(companion_bytes)
        source_files = {
            "coverage_study_core": "scripts/coverage_study_core.py",
            "coverage_gate_calculation": "scripts/coverage_gate_calculation.py",
            "coverage_stage_orchestration": "scripts/coverage_stage_orchestration.py",
            "coverage_stage_finalization": "scripts/coverage_stage_finalization.py",
            "coverage_operator_runner": "scripts/coverage_operator_runner.py",
            "coverage_band_companion": "scripts/coverage_band_companion.py",
            "coverage_late_registration": "scripts/coverage_late_registration.py",
        }
        source_pins = {name: digest((root / path).read_bytes()) for name, path in source_files.items()}

        def register(stage_uuid, stage_kind):
            args, materials, _, _ = make_fixture(stage_uuid=stage_uuid, stage_kind=stage_kind)
            materials["protocol"] = protocol_bytes
            materials["qualified_source_closure"] = canonical(
                {
                    "schema": "coverage-study-qualified-source-closure/2",
                    "source_revision": SOURCE_REVISION,
                    "material_pins": {
                        "coverage_source": digest(materials["coverage_source"]),
                        "production_rerank_source": digest(materials["production_rerank_source"]),
                        "dependency_lock": digest(materials["dependency_lock"]),
                        "band_companion": companion_sha,
                    },
                    "source_pins": source_pins,
                }
            )
            reseal_fixture(args, materials, stage_kind=stage_kind, stage_uuid=stage_uuid)
            registration = json.loads(args["registration_bytes"])
            registration["band_companion_sha256"] = companion_sha
            registration_bytes = canonical(registration)
            args.update(
                registration_bytes=registration_bytes,
                expected_registration_sha256=digest(registration_bytes),
                band_companion_bytes=companion_bytes,
                expected_band_companion_sha256=companion_sha,
                expected_source_pins=source_pins,
            )
            return args

        development_args = register(DEV_STAGE, "development")
        development = core.preflight_stage(**development_args)
        development_receipt = canonical(
            {
                "schema": core.DEVELOPMENT_RECEIPT_SCHEMA,
                "stage_uuid": DEV_STAGE,
                "stage_kind": "development",
                "status": "passed",
                "protocol_sha256": digest(protocol_bytes),
                "source_revision": SOURCE_REVISION,
                "source_closure_sha256": development.pins["qualified_source_closure"],
                "result_sha256": "e" * 64,
            }
        )
        confirmation_args = register(STAGE, "confirmation")
        self.assertEqual(
            development.pins["qualified_source_closure"],
            confirmation_args["expected_pins"]["qualified_source_closure"],
        )
        confirmation_args.update(
            development_receipt_bytes=development_receipt,
            expected_development_receipt_sha256=digest(development_receipt),
            expected_development_stage_uuid=DEV_STAGE,
        )
        confirmation = core.preflight_stage(**confirmation_args)
        self.assertEqual(confirmation.stage_kind, "confirmation")
        self.assertTrue(confirmation.selector_input_map_required)
        self.assertFalse(confirmation.fresh_execution_authorized)

    def test_valid_development_is_preflight_only_and_never_authorizes(self):
        args, *_ = make_fixture()
        prepared = core.preflight_stage(**args)
        self.assertEqual(prepared.status, "preflight-verified-not-admitted")
        self.assertFalse(prepared.fresh_execution_authorized)
        self.assertEqual(len(prepared.operation_ids), 39)
        self.assertEqual(prepared.acquisition_calls, 26)
        self.assertEqual(prepared.scraper_calls, 13)
        self.assertEqual(prepared.health_calls, 1)
        self.assertFalse(prepared.selector_input_map_required)
        self.assertFalse(hasattr(prepared, "clock"))
        self.assertFalse(hasattr(prepared, "permit"))

    def test_versioned_v2_protocol_persistently_requires_selector_input_map(self):
        args, materials, _, _ = make_fixture()
        materials["protocol"] = canonical(
            {
                "schema": "coverage-first-study-protocol/2-draft",
                "selector_input_map_schema": "coverage-selector-input-map/2-draft",
            }
        )
        reseal_fixture(args, materials)
        prepared = core.preflight_stage(**args)
        self.assertTrue(prepared.selector_input_map_required)

        args, materials, _, _ = make_fixture()
        materials["protocol"] = canonical({"selector_input_map_schema": "unsupported-map/99"})
        reseal_fixture(args, materials)
        with self.assertRaisesRegex(core.StudyError, "selector-input-map-schema-unsupported"):
            core.preflight_stage(**args)

    def test_registered_map_schema_requires_registered_status_and_external_pin(self):
        args, materials, _, _ = make_fixture()
        materials["protocol"] = canonical(
            {
                "schema": "coverage-first-study-protocol/2",
                "selector_input_map_schema": "coverage-selector-input-map/2-registered",
                "selector_input_map_status": "registered",
            }
        )
        reseal_fixture(args, materials)
        prepared = core.preflight_stage(**args)
        self.assertTrue(prepared.selector_input_map_required)
        self.assertEqual(prepared.selector_input_map_schema, "coverage-selector-input-map/2-registered")
        self.assertFalse(prepared.fresh_execution_authorized)

        args, materials, _, _ = make_fixture()
        materials["protocol"] = canonical({"selector_input_map_schema": "coverage-selector-input-map/2-registered"})
        reseal_fixture(args, materials)
        with self.assertRaisesRegex(core.StudyError, "selector-input-map-registration-status-required"):
            core.preflight_stage(**args)

    def test_registration_and_materials_require_external_hashes(self):
        args, materials, _, _ = make_fixture()
        changed = dict(materials)
        changed["coverage_source"] = b"changed code bytes"
        args["materials"] = changed
        with self.assertRaisesRegex(core.StudyError, "material-pin-mismatch:coverage_source"):
            core.preflight_stage(**args)

        args, *_ = make_fixture()
        args["expected_registration_sha256"] = "0" * 64
        with self.assertRaisesRegex(core.StudyError, "registration-digest-mismatch"):
            core.preflight_stage(**args)

    def test_old_uuid_and_extra_clock_authority_are_rejected(self):
        args, *_ = make_fixture()
        args["expected_stage_uuid"] = OLD_STAGE
        with self.assertRaisesRegex(core.StudyError, "stage-uuid-not-fresh"):
            core.preflight_stage(**args)

        args, materials, _, registration = make_fixture()
        document = json.loads(registration)
        document["legacy_clock"] = {"stage_uuid": OLD_STAGE}
        registration = canonical(document)
        args["registration_bytes"] = registration
        args["expected_registration_sha256"] = digest(registration)
        with self.assertRaisesRegex(core.StudyError, "registration-schema"):
            core.preflight_stage(**args)

        args, _, _, registration = make_fixture()
        document = json.loads(registration)
        document["operation_ids"][0] = False
        registration = canonical(document)
        args["registration_bytes"] = registration
        args["expected_registration_sha256"] = digest(registration)
        with self.assertRaisesRegex(core.StudyError, "operation-inventory-mismatch"):
            core.preflight_stage(**args)

    def test_source_revision_is_only_a_label_without_matching_sealed_closure(self):
        args, materials, _, _ = make_fixture()
        closure = json.loads(materials["qualified_source_closure"])
        closure["source_revision"] = "b" * 40
        materials["qualified_source_closure"] = canonical(closure)
        reseal_fixture(args, materials)
        with self.assertRaisesRegex(core.StudyError, "qualified-source-revision-mismatch"):
            core.preflight_stage(**args)

    def test_source_closure_rejects_resealed_dependency_pin_drift(self):
        args, materials, _, _ = make_fixture()
        closure = json.loads(materials["qualified_source_closure"])
        closure["material_pins"]["dependency_lock"] = "f" * 64
        materials["qualified_source_closure"] = canonical(closure)
        reseal_fixture(args, materials)
        with self.assertRaisesRegex(core.StudyError, "qualified-source-material-pin-mismatch"):
            core.preflight_stage(**args)

    def test_input_manifest_must_be_stage_bound_and_exact_task_inventory(self):
        args, materials, _, _ = make_fixture()
        bad = json.loads(materials["task_input_manifest"])
        bad["research_tasks"][-1]["task_id"] = "old-research"
        materials["task_input_manifest"] = canonical(bad)
        reseal_fixture(args, materials)
        with self.assertRaisesRegex(core.StudyError, "input-research-task-shape"):
            core.preflight_stage(**args)

        args, materials, _, _ = make_fixture()
        bad = json.loads(materials["reference_manifest"])
        bad["stage_uuid"] = OLD_STAGE
        materials["reference_manifest"] = canonical(bad)
        reseal_fixture(args, materials)
        with self.assertRaisesRegex(core.StudyError, "reference_manifest-stage-mismatch"):
            core.preflight_stage(**args)

    def test_input_preflight_requires_four_natural_size_41_to_80_candidate_pools(self):
        args, materials, _, _ = make_fixture()
        doc = json.loads(materials["task_input_manifest"])
        for row in doc["research_tasks"][:4]:
            row["candidates"].pop()
            row["incumbent_order"].pop()
            compiled = core.coverage.compile_request(
                query=row["query"],
                purpose=row["purpose"],
                facets=row["facets"],
                candidates=row["candidates"],
                incumbent_order=row["incumbent_order"],
            )
            row["compiled_request_sha256"] = digest(compiled.body)
        materials["task_input_manifest"] = canonical(doc)
        reseal_fixture(args, materials)
        with self.assertRaisesRegex(core.StudyError, "input-large-pool-minimum"):
            core.preflight_stage(**args)

    def test_strict_json_rejects_duplicate_nonfinite_and_large_integer_failures(self):
        for raw in (
            b'{"schema":"x","schema":"y"}',
            b'{"schema":"x","v":NaN}',
            b'{"schema":"x","v":' + b"9" * 5000 + b"}",
        ):
            with self.subTest(raw=raw[:32]):
                with self.assertRaises(core.StudyError):
                    core._strict_json(raw, "test")

    def test_confirmation_requires_separately_pinned_development_pass(self):
        args, materials, pins, _ = make_fixture(stage_uuid=STAGE, stage_kind="confirmation")
        with self.assertRaisesRegex(core.StudyError, "confirmation-needs-sealed-development-pass"):
            core.preflight_stage(**args)

        development = canonical(
            {
                "schema": core.DEVELOPMENT_RECEIPT_SCHEMA,
                "stage_uuid": DEV_STAGE,
                "stage_kind": "development",
                "status": "passed",
                "protocol_sha256": pins["protocol"],
                "source_revision": SOURCE_REVISION,
                "source_closure_sha256": pins["qualified_source_closure"],
                "result_sha256": "e" * 64,
            }
        )
        args["development_receipt_bytes"] = development
        args["expected_development_receipt_sha256"] = digest(development)
        args["expected_development_stage_uuid"] = DEV_STAGE
        prepared = core.preflight_stage(**args)
        self.assertFalse(prepared.fresh_execution_authorized)
        self.assertEqual(prepared.stage_kind, "confirmation")

        failed = json.loads(development)
        failed["status"] = "inconclusive"
        failed_bytes = canonical(failed)
        args["development_receipt_bytes"] = failed_bytes
        args["expected_development_receipt_sha256"] = digest(failed_bytes)
        with self.assertRaisesRegex(core.StudyError, "development-stage-not-passed"):
            core.preflight_stage(**args)

        wrong_source = json.loads(development)
        wrong_source["status"] = "passed"
        wrong_source["source_revision"] = "b" * 40
        wrong_source_bytes = canonical(wrong_source)
        args["development_receipt_bytes"] = wrong_source_bytes
        args["expected_development_receipt_sha256"] = digest(wrong_source_bytes)
        with self.assertRaisesRegex(core.StudyError, "development-source-revision-mismatch"):
            core.preflight_stage(**args)

        args["development_receipt_bytes"] = development
        args["expected_development_receipt_sha256"] = digest(development)
        args["expected_development_stage_uuid"] = OLD_STAGE
        with self.assertRaisesRegex(core.StudyError, "development-stage-not-passed"):
            core.preflight_stage(**args)


class ScheduleAndPlanTests(unittest.TestCase):
    def test_frozen_stability_task_indices_are_1_4_7_8(self):
        calls = core.selector_inventory([None] * 5)
        self.assertEqual(len(calls), 39)
        variants = {call.operation_id.split("-")[1] for call in calls if "-repeat-" in call.operation_id}
        self.assertEqual(variants, {"01", "04", "07", "08"})
        self.assertEqual(sum(call.family == "navigation" for call in calls), 5)
        self.assertLessEqual(len(calls), 44)
        with self.assertRaisesRegex(core.StudyError, "navigation-skip-not-production-guard"):
            core.selector_inventory(["native-top1", None, None, None, None])

    def test_acquisition_plan_uses_normalized_names_and_per_task_limits(self):
        args, materials, pins, _ = make_fixture()
        self.assertEqual(
            core.validate_acquisition_plan(
                materials["acquisition_plan"],
                expected_sha256=pins["acquisition_plan"],
                expected_stage_uuid=STAGE,
                expected_task_ids=TASKS,
            ),
            26,
        )
        doc = json.loads(materials["acquisition_plan"])
        doc["tasks"][0]["engine_calls"]["wiki"] = 1
        del doc["tasks"][0]["engine_calls"]["wikipedia"]
        bad = canonical(doc)
        with self.assertRaisesRegex(core.StudyError, "acquisition-engine-names"):
            core.validate_acquisition_plan(
                bad,
                expected_sha256=digest(bad),
                expected_stage_uuid=STAGE,
                expected_task_ids=TASKS,
            )

    def test_acquisition_plan_has_53_call_stage_limit_and_exact_task_rows(self):
        args, materials, pins, _ = make_fixture()
        doc = json.loads(materials["acquisition_plan"])
        for row in doc["tasks"]:
            row["engine_calls"] = {"wikipedia": 2, "arxiv": 2, "github": 1, "openalex": 1}
        over = canonical(doc)
        with self.assertRaisesRegex(core.StudyError, "acquisition-stage-limit"):
            core.validate_acquisition_plan(
                over,
                expected_sha256=digest(over),
                expected_stage_uuid=STAGE,
                expected_task_ids=TASKS,
            )
        doc["tasks"].pop()
        missing = canonical(doc)
        with self.assertRaisesRegex(core.StudyError, "acquisition-task-count"):
            core.validate_acquisition_plan(
                missing,
                expected_sha256=digest(missing),
                expected_stage_uuid=STAGE,
                expected_task_ids=TASKS,
            )

    def test_capture_plan_enforces_640_plus_one_separate_health(self):
        args, materials, pins, _ = make_fixture()
        self.assertEqual(
            core.validate_capture_plan(
                materials["capture_plan"],
                expected_sha256=pins["capture_plan"],
                expected_stage_uuid=STAGE,
                expected_task_ids=TASKS,
            ),
            13,
        )
        doc = json.loads(materials["capture_plan"])
        for row in doc["tasks"]:
            row["scraper_calls"] = 50
        over = canonical(doc)
        with self.assertRaisesRegex(core.StudyError, "capture-stage-limit"):
            core.validate_capture_plan(
                over,
                expected_sha256=digest(over),
                expected_stage_uuid=STAGE,
                expected_task_ids=TASKS,
            )
        doc["health_calls"] = 0
        bad_health = canonical(doc)
        with self.assertRaisesRegex(core.StudyError, "capture-health-call-count"):
            core.validate_capture_plan(
                bad_health,
                expected_sha256=digest(bad_health),
                expected_stage_uuid=STAGE,
                expected_task_ids=TASKS,
            )


class OneShotBudgetAndInventoryTests(unittest.TestCase):
    def test_ledger_requires_a_pinned_preflight_schedule(self):
        with self.assertRaisesRegex(core.StudyError, "prepared-stage-required"):
            core.StudyRun(["arbitrary-operation"])

        prepared, *_ = make_fixture()
        stage = core.preflight_stage(**prepared)
        altered = core.PreparedStage(
            stage_uuid=stage.stage_uuid,
            stage_kind=stage.stage_kind,
            source_revision=stage.source_revision,
            registration_sha256=stage.registration_sha256,
            pins=stage.pins,
            navigation_skip_reasons=stage.navigation_skip_reasons,
            operation_ids=("arbitrary-operation",),
            acquisition_calls=stage.acquisition_calls,
            scraper_calls=stage.scraper_calls,
            health_calls=stage.health_calls,
        )
        with self.assertRaisesRegex(core.StudyError, "prepared-operation-inventory-mismatch"):
            core.StudyRun(altered)

    def test_full_registered_schedule_closes_only_after_all_ordered_successes(self):
        run, ids = make_run()
        for operation_id in ids:
            run.begin(operation_id)
            run.complete(operation_id, input_tokens=10, output_tokens=20)
        result = run.close()
        self.assertEqual(result.status, "all-registered-calls-complete")
        self.assertTrue(result.all_calls_complete)
        self.assertEqual(len(result.rows), 39)
        self.assertEqual(result.input_tokens, 390)
        self.assertEqual(result.output_tokens, 780)

    def test_unknown_usage_is_terminal_and_all_later_slots_are_uninvoked(self):
        run, ids = make_run()
        run.begin(ids[0])
        with self.assertRaisesRegex(core.StudyError, "unknown-or-invalid-usage"):
            run.complete(ids[0], input_tokens=None, output_tokens=0)
        with self.assertRaisesRegex(core.StudyError, "stage-terminal"):
            run.begin(ids[1])
        result = run.close()
        self.assertFalse(result.all_calls_complete)
        self.assertEqual(result.rows[0].state, "partial-or-interrupted")
        self.assertTrue(all(row.state == "not-invoked-after-terminal-stop" for row in result.rows[1:]))

    def test_aggregate_output_reserve_failure_retains_stop_and_no_partial_credit(self):
        run, ids = make_run()
        for operation_id in ids[:8]:
            run.begin(operation_id)
            run.complete(operation_id, input_tokens=1, output_tokens=core.MAX_CALL_OUTPUT)
        with self.assertRaisesRegex(core.StudyError, "output-reserve-failed"):
            run.begin(ids[8])
        result = run.close()
        self.assertFalse(result.all_calls_complete)
        self.assertEqual(result.rows[8].state, "preflight-budget-stop")
        self.assertTrue(all(row.state == "not-invoked-after-terminal-stop" for row in result.rows[9:]))
        self.assertEqual(result.output_tokens, core.MAX_OUTPUT_TOTAL)

    def test_external_failure_is_terminal_no_retry_and_no_partial_science(self):
        run, ids = make_run()
        run.begin(ids[0])
        with self.assertRaisesRegex(core.StudyError, "external-failure"):
            run.external_failure(ids[0], state="transport-or-http-failure")
        result = run.close()
        self.assertFalse(result.all_calls_complete)
        self.assertEqual(result.rows[0].state, "transport-or-http-failure")
        with self.assertRaisesRegex(core.StudyError, "stage-terminal"):
            run.begin(ids[0])

    def test_invalid_complete_response_and_out_of_order_are_terminal(self):
        run, ids = make_run()
        run.begin(ids[0])
        with self.assertRaisesRegex(core.StudyError, "invalid-complete-response"):
            run.complete(ids[0], input_tokens=1, output_tokens=1, response_state="complete-invalid-response")
        self.assertFalse(run.close().all_calls_complete)

        other, _ = make_run()
        with self.assertRaisesRegex(core.StudyError, "operation-order-mismatch"):
            other.begin(ids[1])
        closure = other.close()
        self.assertFalse(closure.all_calls_complete)
        self.assertEqual(closure.rows[0].state, "preflight-integrity-stop")

    def test_early_close_cannot_return_partial_science(self):
        run, _ = make_run()
        with self.assertRaisesRegex(core.StudyError, "schedule-incomplete"):
            run.close()
        result = run.close()
        self.assertFalse(result.all_calls_complete)
        self.assertEqual(result.rows[0].state, "preflight-integrity-stop")


def native_preflight_b64(raw):
    return base64.b64encode(raw).decode("ascii")


def native_preflight_envelope(args):
    out = {}
    for key, value in args.items():
        if key == "materials":
            out["materials_base64"] = {name: native_preflight_b64(raw) for name, raw in value.items()}
        elif key.endswith("_bytes"):
            out[key.removesuffix("_bytes") + "_base64"] = native_preflight_b64(value) if value is not None else None
        else:
            out[key] = value
    return out


def reseal_registration(args, **updates):
    doc = json.loads(args["registration_bytes"])
    doc.update(updates)
    raw = canonical(doc)
    args.update(registration_bytes=raw, expected_registration_sha256=digest(raw))


def native_preflight_cases():
    args, materials, _, _ = make_fixture()
    yield "development", args
    skips = ("production-arity-lt-2", None, "production-sensitive-query", "production-too-long", None)
    args, *_ = make_fixture(navigation_skips=skips)
    yield "skips", args
    for schema, status in (
        ("coverage-selector-input-map/2-draft", None),
        ("coverage-selector-input-map/2-registered", "registered"),
        ("unsupported/99", None),
        ("coverage-selector-input-map/2-registered", "draft"),
    ):
        args, materials, _, _ = make_fixture()
        materials["protocol"] = canonical({"selector_input_map_schema": schema, "selector_input_map_status": status})
        reseal_fixture(args, materials)
        yield "protocol-" + schema + "-" + str(status), args
    for schema, status in (
        ("coverage-selector-input-map/2-registered", "registered"),
        ("unsupported/99", "registered"),
    ):
        args, materials, _, _ = make_fixture()
        prefix = canonical({"selector_input_map_schema": schema, "selector_input_map_status": status})
        materials["protocol"] = prefix[:-1] + b',"large_integer":' + b"9" * 400 + b"}"
        reseal_fixture(args, materials)
        yield "large-integer-" + schema, args
    args, materials, _, _ = make_fixture()
    materials["protocol"] = (
        b'{"selector_input_map_schema":"unsupported/99","nested":' + b"[" * 110 + b"0" + b"]" * 110 + b"}"
    )
    reseal_fixture(args, materials)
    yield "deep-unsupported-protocol", args
    args, materials, _, _ = make_fixture()
    doc = json.loads(materials["task_input_manifest"])
    doc["research_tasks"][0]["compiled_request_sha256"] = "0" * 64
    materials["task_input_manifest"] = canonical(doc)
    reseal_fixture(args, materials)
    yield "resealed-request", args
    args, materials, _, _ = make_fixture()
    doc = json.loads(materials["task_input_manifest"])
    doc["navigation_tasks"][0]["w0_order"] = ["other-1", "other-1"]
    materials["task_input_manifest"] = canonical(doc)
    reseal_fixture(args, materials)
    yield "resealed-navigation", args
    args, materials, _, _ = make_fixture()
    doc = json.loads(materials["capture_plan"])
    doc["health_calls"] = True
    materials["capture_plan"] = canonical(doc)
    args["capture_plan_bytes"] = materials["capture_plan"]
    reseal_fixture(args, materials)
    yield "resealed-health", args
    args, materials, _, _ = make_fixture()
    doc = json.loads(materials["acquisition_plan"])
    doc["tasks"][0]["engine_calls"]["wikipedia"] = 3
    materials["acquisition_plan"] = canonical(doc)
    args["acquisition_plan_bytes"] = materials["acquisition_plan"]
    reseal_fixture(args, materials)
    yield "resealed-acquisition", args
    args, materials, _, _ = make_fixture()
    materials["task_input_manifest"] += b"\n"
    reseal_fixture(args, materials)
    yield "noncanonical-manifest", args
    args, materials, _, _ = make_fixture()
    materials["coverage_source"] += b"changed"
    yield "unsealed-source", args
    args, *_ = make_fixture()
    reseal_registration(args, operation_ids=[])
    yield "operation-inventory", args
    args, *_ = make_fixture()
    args["forbidden_stage_uuids"] = (args["expected_stage_uuid"],)
    yield "reused-stage", args
    # Version 2 uses an independently supplied source pin map and companion.
    args, materials, _, _ = make_fixture(stage_kind="confirmation")
    companion = b"independent companion"
    source_pins = {"example": "b" * 64}
    closure = json.loads(materials["qualified_source_closure"])
    closure.update(schema="coverage-study-qualified-source-closure/2", source_pins=source_pins)
    closure["material_pins"]["band_companion"] = digest(companion)
    materials["qualified_source_closure"] = canonical(closure)
    reseal_fixture(args, materials, stage_kind="confirmation")
    reseal_registration(args, band_companion_sha256=digest(companion))
    receipt = canonical(
        {
            "schema": core.DEVELOPMENT_RECEIPT_SCHEMA,
            "stage_uuid": DEV_STAGE,
            "stage_kind": "development",
            "status": "passed",
            "protocol_sha256": digest(materials["protocol"]),
            "source_revision": SOURCE_REVISION,
            "source_closure_sha256": digest(materials["qualified_source_closure"]),
            "result_sha256": "e" * 64,
        }
    )
    args.update(
        band_companion_bytes=companion,
        expected_band_companion_sha256=digest(companion),
        expected_source_pins=source_pins,
        development_receipt_bytes=receipt,
        expected_development_receipt_sha256=digest(receipt),
        expected_development_stage_uuid=DEV_STAGE,
    )
    yield "confirmation-v2", args
    bad = copy.deepcopy(args)
    receipt_doc = json.loads(receipt)
    receipt_doc["status"] = "failed"
    bad["development_receipt_bytes"] = canonical(receipt_doc)
    bad["expected_development_receipt_sha256"] = digest(bad["development_receipt_bytes"])
    yield "resealed-failed-development", bad
    bad = copy.deepcopy(args)
    bad["expected_source_pins"] = {"example": "c" * 64}
    yield "source-code-pin-drift", bad


class NativeStudyPreflightTests(unittest.TestCase):
    def test_native_fixture_matches_independent_python_contract(self):
        args, *_ = make_fixture()
        raw = canonical(native_preflight_envelope(args)) + b"\n"
        path = Path(__file__).resolve().parents[1] / "crates/ssx-infra/tests/fixtures/study-preflight-development.json"
        self.assertEqual(path.read_bytes(), raw)

    @unittest.skipUnless(os.environ.get("SSX_STUDY_PREFLIGHT_BINARY"), "native binary not configured")
    def test_native_binary_matches_python_preflight(self):
        binary = os.environ["SSX_STUDY_PREFLIGHT_BINARY"]
        root = os.environ["SLOPSEARX_TEST_TEMP_ROOT"]
        for name, args in native_preflight_cases():
            with self.subTest(case=name):
                try:
                    expected = dataclasses.asdict(core.preflight_stage(**args))
                    expected = json.loads(json.dumps(expected))
                except core.StudyError:
                    expected = None
                raw = canonical(native_preflight_envelope(args))
                with tempfile.NamedTemporaryFile(dir=root) as handle:
                    handle.write(raw)
                    handle.flush()
                    result = subprocess.run(
                        [binary, "preflight-study", handle.name, digest(raw)],
                        capture_output=True,
                        check=False,
                    )
                if expected is None:
                    self.assertNotEqual(result.returncode, 0, result.stdout)
                else:
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(json.loads(result.stdout), expected)


def read_frozen_fixture_pinned(path, expected):
    raw = path.read_bytes()
    assert digest(raw) == expected
    return json.loads(raw)


class FrozenPipelineDifferentialTests(unittest.TestCase):
    def test_native_frozen_collection_and_consumer_match_python_projection(self):
        executable = os.environ.get("SSX_FROZEN_PIPELINE_BINARY")
        fixture = os.environ.get("SSX_FROZEN_PIPELINE_DIFFERENTIAL_DIR")
        if not executable or not fixture:
            self.skipTest("native sealed-collection fixture and replay executable not configured")
        from scripts import coverage_consumer_inputs as consumer
        from scripts import coverage_frozen_pool_inputs as frozen
        from scripts import coverage_pipeline_inputs as pipeline

        root = Path(fixture)
        collection = root / "collection"
        prior = json.loads((root / "pipeline.json").read_bytes())
        manifest_pin = prior["stage_manifest_sha256"]
        admission_pin = prior["admission_sha256"]
        evidence_pin = prior["frozen_pool_evidence_sha256"]

        def native(*arguments):
            return subprocess.run(
                [executable, *map(str, arguments)], capture_output=True, check=True, timeout=30
            ).stdout

        collection_args = (collection, manifest_pin, admission_pin, evidence_pin)
        pipeline_raw = native("prepare-frozen-pipeline-inputs", *collection_args)
        actual = json.loads(pipeline_raw)
        assert actual == prior
        manifest = read_frozen_fixture_pinned(collection / "acquisition-manifest.json", manifest_pin)
        index = read_frozen_fixture_pinned(collection / "frozen-pool-index.json", actual["snapshot_index_sha256"])
        evidence = read_frozen_fixture_pinned(collection / "frozen-pool-evidence.json", evidence_pin)
        operations = {
            row["operation_id"]: read_frozen_fixture_pinned(collection / row["file"], row["sha256"])
            for row in index["operations"]
        }
        # The native CLI independently verifies the collection. Give the Python
        # projection oracle those same verified snapshot bytes via its sealed view.
        verified = frozen.VerifiedPoolSnapshotSource(
            snapshots_directory=collection,
            snapshot_index_sha256=actual["snapshot_index_sha256"],
            pool_manifest_sha256=manifest_pin,
            pool_index=index,
            operations=operations,
            evidence_sha256=evidence_pin,
            availability_sha256=evidence["availability_sha256"],
            collector_receipt_sha256=evidence["collector_receipt_sha256"],
            execution_profile="coverage-acquisition-profile/2",
            proof_sha256=digest(frozen._canonical({"index": index, "operations": operations})),
            _seal=frozen._VERIFIED_SEAL,
        )
        projection, registration = frozen._verify_native_selector_inputs(
            native("prepare-collected-selector-inputs", *collection_args), verified
        )
        oracle = pipeline.build_pipeline_inputs(
            manifest["research_cases"],
            snapshots_directory=collection,
            expected_snapshot_index_sha256=actual["snapshot_index_sha256"],
            expected_stage_manifest_sha256=manifest_pin,
            stage_uuid=actual["stage_uuid"],
            source_revision=manifest["source_revision"],
            protocol_sha256=manifest["protocol_sha256"],
            cohorts_sha256=manifest["cohorts_sha256"],
            candidate_identity_sha256=evidence["candidate_identity_sha256"],
            candidate_endpoint_sha256=evidence["candidate_endpoint_sha256"],
            expected_execution_profile=verified.execution_profile,
            verified_frozen_corpus=verified,
            native_selector_inputs=projection,
        )
        assert actual["task_input_manifest_json"].encode() == registration
        assert pipeline._canonical(actual["capture_manifest"]) == oracle.pop("capture_manifest_bytes")
        assert {key: actual[key] for key in oracle} == oracle

        pipeline_file = root / "native-pipeline.json"
        pipeline_file.write_bytes(pipeline_raw)
        consumer_path = root / "consumer.json"
        consumer_raw = consumer_path.read_bytes()
        input_doc = json.loads(consumer_raw)
        result = json.loads(
            native(
                "prepare-frozen-consumer-inputs",
                pipeline_file,
                digest(pipeline_raw),
                consumer_path,
                digest(consumer_raw),
            )
        )
        expected = json.loads((root / "expected.json").read_bytes())
        assert result == {**expected, "pipeline_sha256": digest(pipeline_raw)}
        assert result["provider_requests"] == 0
        assert result["fresh_execution_authorized"] is False

        pair_bytes = native(
            "prepare-frozen-answer-pair-input",
            pipeline_file,
            digest(pipeline_raw),
            consumer_path,
            digest(consumer_raw),
        )
        assert digest(pair_bytes) == result["answer_pair_input_sha256"]
        pair_file = root / "native-answer-pair-input.json"
        pair_file.write_bytes(pair_bytes)
        rebuilt_material = native("prepare-answer-material", pair_file, digest(pair_bytes), actual["stage_uuid"])
        assert json.loads(rebuilt_material) == result["answer_task_material"]

        capture = input_doc["capture"]
        artifacts = {key: value.encode() for key, value in capture["context_artifacts"].items()}
        for index, (task, supplied, answer_task) in enumerate(
            zip(oracle["tasks"], input_doc["tasks"], result["answer_task_material"]["tasks"], strict=True), start=1
        ):
            contexts = consumer.task_capture_contexts(
                task_id=task["task_id"],
                stage_uuid=actual["stage_uuid"],
                source_ids=list(task["source_id_by_card_id"].values()),
                capture_inventory_bytes=capture["inventory_json"].encode(),
                expected_capture_inventory_sha256=capture["inventory_sha256"],
                context_artifacts=artifacts,
            )
            pair = consumer.prepare_pair(
                task_index=index,
                task_id=task["task_id"],
                task_question=task["query"],
                purpose=task["purpose"],
                critical_checks=supplied["critical_checks"],
                card_ids=task["native_order"],
                source_id_by_card_id=task["source_id_by_card_id"],
                captures=contexts,
                expected_capture_inventory_sha256=digest(consumer._canonical(contexts)),
                orders=supplied["orders"],
            )
            assert base64.b64decode(answer_task["catalog_base64"], validate=True) == pair.private_catalog_bytes
            assert answer_task["catalog_sha256"] == pair.catalog_sha256
            for expected_answer, answer in zip(pair.answers, answer_task["answers"], strict=True):
                assert answer["arm"] == expected_answer.arm
                assert base64.b64decode(answer["body_base64"], validate=True) == expected_answer.body
                assert answer["body_sha256"] == expected_answer.body_sha256
                assert answer["delivered_source_ids"] == list(expected_answer.delivered_source_ids)
                assert answer["delivered_evidence_ids"] == list(expected_answer.delivered_evidence_ids)

        corrupt = json.loads(consumer_raw)
        inventory = json.loads(corrupt["capture"]["inventory_json"])
        inventory["sources"][0], inventory["sources"][1] = inventory["sources"][1], inventory["sources"][0]
        resealed = pipeline._canonical(inventory)
        corrupt["capture"]["inventory_json"] = resealed.decode()
        corrupt["capture"]["inventory_sha256"] = digest(resealed)
        corrupt_raw = consumer._canonical(corrupt)
        corrupt_path = root / "consumer-reordered.json"
        corrupt_path.write_bytes(corrupt_raw)
        for command in ("prepare-frozen-consumer-inputs", "prepare-frozen-answer-pair-input"):
            refused = subprocess.run(
                [
                    executable,
                    command,
                    str(pipeline_file),
                    digest(pipeline_raw),
                    str(corrupt_path),
                    digest(corrupt_raw),
                ],
                capture_output=True,
                check=False,
                timeout=30,
            )
            assert refused.returncode != 0
            assert not refused.stdout
            assert b"source order or provenance mismatch" in refused.stderr

    def test_retained_registered_pairs_match_python_orchestration(self):
        fixture = os.environ.get("SSX_RETAINED_PAIRS_DIFFERENTIAL_DIR")
        if not fixture:
            self.skipTest("native retained-pairs fixture not configured")
        import asyncio
        from types import SimpleNamespace

        from scripts import coverage_assessment_packets as packets
        from scripts import coverage_consumer_inputs as consumer
        from scripts import coverage_operator_runner as runner
        from scripts import coverage_stage_orchestration as orchestration

        root = Path(fixture)
        pipeline = json.loads((root / "production-pipeline.json").read_bytes())
        cohort = json.loads((root / "production-cohort.json").read_bytes())
        orders = json.loads((root / "production-selector-orders.json").read_bytes())
        raw_inventory = (root / "production-inventory.json").read_bytes()
        stage = pipeline["stage_uuid"]
        artifacts = {path.name: path.read_bytes() for path in root.glob("context-*.json")}
        task_contexts = {}
        task_checks = {}
        task_metadata = {}
        research_orders = {}
        for task, case, selected in zip(pipeline["tasks"], cohort, orders, strict=True):
            task_id = task["task_id"]
            assert task_id == case["task_id"]
            task_contexts[task_id] = consumer.task_capture_contexts(
                task_id=task_id,
                stage_uuid=stage,
                source_ids=list(task["source_id_by_card_id"].values()),
                capture_inventory_bytes=raw_inventory,
                expected_capture_inventory_sha256=hashlib.sha256(raw_inventory).hexdigest(),
                context_artifacts=artifacts,
            )
            _, task_checks[task_id] = packets._facet_and_check_contract(case, task)
            task_metadata[task_id] = {"query": task["query"], "purpose": task["purpose"]}
            w0 = selected["w0"]
            research_orders[task_id] = {
                "w0": w0 + [card for card in task["native_order"] if card not in w0],
                "candidate": selected["candidate"],
            }

        async def compare_and_compile(requests):
            assert consumer._canonical(requests) == (root / "answer-pairs-input.json").read_bytes()
            return {request["task_id"]: consumer.prepare_pair(**request) for request in requests}

        tasks, _ = asyncio.run(
            orchestration._prepare_answer_tasks(
                SimpleNamespace(stage_uuid=stage),
                pipeline,
                SimpleNamespace(task_contexts=task_contexts, task_checks=task_checks, task_metadata=task_metadata),
                SimpleNamespace(research_orders=research_orders),
                json.loads(raw_inventory),
                compile_pairs=compare_and_compile,
            )
        )
        assert runner._answer_task_artifact_bytes(stage, tasks) == (root / "answer-task-material.json").read_bytes()


def bind_saved_import_origin(origin, **bindings):
    """Bind a legacy fixture to its real cohort bytes with a profile-2 manifest."""
    from scripts import coverage_saved_corpus as saved

    collection, capture = origin.collection_directory, origin.capture_stage_directory

    def rewrite(path, **fields):
        data = json.loads(path.read_bytes())
        data.update(fields)
        raw = saved._canonical(data)
        path.write_bytes(raw)
        return digest(raw)

    manifest_pin = rewrite(
        collection / "acquisition-manifest.json",
        cohorts_sha256=bindings["cohorts_sha256"],
        schema="coverage-live-acquisition-manifest/2",
        execution_profile="coverage-acquisition-profile/2",
    )
    index_path = collection / "frozen-pool-index.json"
    index = json.loads(index_path.read_bytes())
    capture_manifest_path = capture / "source-manifest.json"
    capture_sources = json.loads(capture_manifest_path.read_bytes())["sources"]
    attempted_source = capture_sources[0]
    duplicate_operation = index["operations"][1]["operation_id"]
    duplicate_index = next(
        i
        for i, source in enumerate(capture_sources)
        if source["task_id"] == duplicate_operation and source["result_index"] == 1
    )
    duplicate_source = capture_sources[duplicate_index]
    duplicate_source.update(url=attempted_source["url"], source_id=attempted_source["source_id"])
    for row in index["operations"]:
        pool_path = collection / row["file"]
        pool = json.loads(pool_path.read_bytes())
        if row["operation_id"] == duplicate_operation:
            pool["operation"]["canonical_response"]["results"][0]["url"] = duplicate_source["url"]
        row["sha256"] = rewrite(
            pool_path,
            operation=pool["operation"],
            cohorts_sha256=bindings["cohorts_sha256"],
            stage_manifest_sha256=manifest_pin,
            schema="coverage-native-pool-snapshot/2",
        )
        row["bytes"] = pool_path.stat().st_size
    index_pin = rewrite(index_path, operations=index["operations"], pool_manifest_sha256=manifest_pin, **bindings)
    admission_pin = rewrite(collection / "admission.json", stage_manifest_sha256=manifest_pin, **bindings)
    summary_pin = rewrite(collection / "collection-summary.json", stage_manifest_sha256=manifest_pin)
    receipt_pin = rewrite(
        collection / "collector-receipt.json",
        **bindings,
        pool_manifest_sha256=manifest_pin,
        pool_snapshot_index_sha256=index_pin,
        admission_sha256=admission_pin,
        collection_summary_sha256=summary_pin,
    )
    evidence_pin = rewrite(
        collection / "frozen-pool-evidence.json",
        **bindings,
        pool_manifest_sha256=manifest_pin,
        pool_snapshot_index_sha256=index_pin,
        collector_receipt_sha256=receipt_pin,
    )
    capture_manifest_pin = rewrite(capture_manifest_path, sources=capture_sources, **bindings)
    qualification_path = capture / "protected-capture-qualification.json"
    qualification = json.loads(qualification_path.read_bytes())
    qualification["bindings"].update({key: value for key, value in bindings.items() if key != "cohorts_sha256"})
    qualification_pin = rewrite(qualification_path, bindings=qualification["bindings"])
    prior_inventory = json.loads((capture / "inventory.json").read_bytes())
    duplicate_row = prior_inventory["sources"][duplicate_index]
    assert duplicate_row["status"] == "source_response_failure" and duplicate_row["attempted"]
    duplicate_row.update(
        duplicate_source,
        status="duplicate_url_not_attempted",
        attempted=False,
        failure_code=None,
        receipt_sha256=None,
        response_sha256=None,
        response_body_bytes=None,
        observed_response_body_bytes=None,
        response_content_encoding=None,
        timeout_seconds_applied=None,
        transport_dispatch_count=None,
        response_bytes_limit_applied=None,
    )
    former_slot = capture / f"source-{duplicate_index + 1:04d}"
    (former_slot / "receipt.json").unlink()
    (former_slot / "response.bin").unlink()
    former_slot.rmdir()
    qualification_reference = prior_inventory["protected_capture_qualification"]
    qualification_reference.update(receipt_sha256=qualification_pin, bindings=qualification["bindings"])
    capture_inventory_pin = rewrite(
        capture / "inventory.json",
        cohorts_sha256=bindings["cohorts_sha256"],
        source_manifest_sha256=capture_manifest_pin,
        protected_capture_qualification=qualification_reference,
        sources=prior_inventory["sources"],
        owned_http_calls=prior_inventory["owned_http_calls"] - 1,
        scrape_calls=prior_inventory["scrape_calls"] - 1,
    )
    return dataclasses.replace(
        origin,
        registration=dataclasses.replace(
            origin.registration,
            **bindings,
            evidence_sha256=evidence_pin,
            collector_receipt_sha256=receipt_pin,
        ),
        expected_package_sha256=saved.package_sha256(collection, capture),
        expected_collection_receipt_inventory_sha256=saved.resource_evidence.receipt_inventory_sha256(collection),
        expected_capture_inventory_sha256=capture_inventory_pin,
        expected_capture_manifest_sha256=capture_manifest_pin,
    )


class SavedDevelopmentDifferentialTests(unittest.TestCase):
    def test_native_import_matches_historical_saved_development_contract(self):
        executable = os.environ.get("SSX_SAVED_DEVELOPMENT_BINARY")
        if not executable:
            self.skipTest("native saved-development executable not configured")
        from scripts import coverage_late_registration as late
        from scripts import coverage_saved_corpus as saved
        from scripts import coverage_stage_orchestration as orchestration
        from tests.test_coverage_saved_corpus import _current_binding, _origin_package, _write_private

        executable = Path(executable).resolve(strict=True)
        with tempfile.TemporaryDirectory(dir=os.environ["SLOPSEARX_TEST_TEMP_ROOT"]) as directory:
            root = Path(directory).resolve()
            origin, cases, _, collection, capture = _origin_package(root)
            manifest = json.loads((collection / "acquisition-manifest.json").read_bytes())
            navigation = manifest["navigation_targets"]
            cohorts = root / "cohorts.json"
            _write_private(
                cohorts,
                canonical(
                    {"stages": [{"stage": "development", "research_cases": cases, "navigation_targets": navigation}]}
                ),
            )
            closure = root / "source-closure.json"
            candidate = root / "candidate.json"
            _write_private(closure, canonical({"source_revision": "b" * 40}))
            _write_private(candidate, canonical({"runtime": {"revision": "a" * 40}}))
            endpoint = "https://fixture.example.test"
            origin = bind_saved_import_origin(
                dataclasses.replace(origin, navigation_targets=tuple(navigation)),
                cohorts_sha256=digest(cohorts.read_bytes()),
                candidate_identity_sha256=digest(candidate.read_bytes()),
                candidate_endpoint_sha256=digest(endpoint.encode()),
            )
            capture_module = json.loads((capture / "protected-capture-qualification.json").read_bytes())["bindings"][
                "capture_module_sha256"
            ]
            protocol = root / "protocol.json"
            _write_private(
                protocol,
                canonical(
                    {
                        "schema": "coverage-first-study-protocol/3",
                        "pool_input_mode": "frozen-pool/1",
                        "pool_input_mode_by_stage": {"development": "saved-corpus/1", "confirmation": "frozen-pool/1"},
                        "inputs": {"source_artifact_reuse": "development-only"},
                        "cohorts_sha256": origin.registration.cohorts_sha256,
                        "saved_development_origin": {
                            "stage_uuid": origin.registration.stage_uuid,
                            "source_revision": origin.registration.source_revision,
                            "package_sha256": origin.expected_package_sha256,
                            "capture_producer_source_sha256": capture_module,
                            "historical_grades_reused": False,
                            "original_quality_credit": False,
                        },
                    }
                ),
            )
            binding = dataclasses.replace(
                _current_binding(origin, source_revision="b" * 40),
                protocol_sha256=digest(protocol.read_bytes()),
                source_closure_sha256=digest(closure.read_bytes()),
            )
            stage = dataclasses.asdict(binding)
            package = stage.pop("origin_package_sha256")
            stage.pop("import_authority_receipt_sha256")

            # The synthetic custodian derives its receipt from the independently
            # verified legacy package. The Rust child receives only pinned files.
            saved.verify_and_import_saved_corpus(origin, binding, cases, navigation)
            permit_raw = canonical(
                {
                    "schema": "coverage-operator-authority-receipt/1",
                    "decision": "allow",
                    "scope": "saved-corpus-import",
                    "bindings": {k: v for k, v in stage.items() if k != "stage_kind"}
                    | {"origin_package_sha256": package},
                }
            )
            authority = root / "custody"
            authority.mkdir(mode=0o700)
            receipt = authority / "import.receipt"
            _write_private(receipt, permit_raw)
            binding = dataclasses.replace(binding, import_authority_receipt_sha256=digest(permit_raw))
            oracle = saved.verify_and_import_saved_corpus(origin, binding, cases, navigation)
            acquisition_manifest = (collection / "acquisition-manifest.json").read_bytes()
            plan = orchestration.StagePlan(
                stage_uuid=binding.stage_uuid,
                stage_kind=binding.stage_kind,
                source_revision=binding.source_revision,
                protocol_bytes=protocol.read_bytes(),
                cohorts_bytes=cohorts.read_bytes(),
                acquisition_plan_bytes=oracle.acquisition_plan_bytes,
                acquisition_manifest_bytes=acquisition_manifest,
                source_closure_sha256=binding.source_closure_sha256,
                research_cases=tuple(cases),
                navigation_targets=tuple(navigation),
                candidate_identity_bytes=candidate.read_bytes(),
                candidate_endpoint_sha256=binding.candidate_endpoint_sha256,
                packet_stage_uuid=binding.packet_stage_uuid,
                stage_started_monotonic=1.0,
                stage_deadline_monotonic=2.0,
                expected_acquisition_manifest_sha256=digest(acquisition_manifest),
                pool_input_mode="saved-corpus/1",
                saved_origin=origin,
            )
            oracle_reference = late.saved_corpus_import_reference(oracle, plan=plan)
            historical_receipt = json.loads(oracle.import_receipt_bytes)
            self.assertEqual(oracle.origin_capture_result.unattempted_count, 1)
            self.assertEqual(historical_receipt["source_rows"], oracle.origin_capture_result.source_count)
            self.assertEqual(json.loads(oracle_reference)["source_rows"], oracle.historical_scrape_calls)
            self.assertEqual(historical_receipt["source_rows"], oracle.historical_scrape_calls + 1)
            bad_receipt = saved._canonical(historical_receipt | {"source_rows": oracle.historical_scrape_calls})
            with self.assertRaisesRegex(late.LateRegistrationError, "saved-corpus-import-receipt-mismatch"):
                late.saved_corpus_import_reference(
                    dataclasses.replace(
                        oracle, import_receipt_bytes=bad_receipt, import_receipt_sha256=digest(bad_receipt)
                    ),
                    plan=plan,
                )
            registration = origin.registration
            config = {
                "schema": "slopsearx-registered-saved-development-import/1",
                "stage": stage,
                "origin": {
                    "stage_uuid": registration.stage_uuid,
                    "source_revision": registration.source_revision,
                    "source_closure_sha256": registration.source_closure_sha256,
                    "protocol_sha256": registration.protocol_sha256,
                    "package_sha256": package,
                    "acquisition_plan_sha256": registration.acquisition_plan_sha256,
                    "operation_runner_source_sha256": origin.operation_runner_source_sha256,
                    "capture_producer_source_sha256": capture_module,
                    "collection_receipt_inventory_sha256": origin.expected_collection_receipt_inventory_sha256,
                    "frozen_pool_evidence_sha256": registration.evidence_sha256,
                    "collector_receipt_sha256": registration.collector_receipt_sha256,
                    "availability_sha256": registration.availability_sha256,
                    "capture_manifest_sha256": origin.expected_capture_manifest_sha256,
                    "capture_inventory_sha256": origin.expected_capture_inventory_sha256,
                },
                "protocol": str(protocol),
                "cohorts": str(cohorts),
                "collection": str(collection),
                "capture": str(capture),
                "operation_runner_source_sidecar": str(origin.operation_runner_source_sidecar),
            }
            descriptor = root / "inputs.json"
            output_root = root / "out"
            output_root.mkdir(mode=0o700)

            def run(name, *, configuration=config, receipt_pin=digest(permit_raw)):
                raw = canonical(configuration)
                _write_private(descriptor, raw)
                output = output_root / name
                result = subprocess.run(
                    [
                        str(executable),
                        "import-registered-development-corpus",
                        "--inputs",
                        str(descriptor),
                        "--inputs-sha256",
                        digest(raw),
                        "--authority-receipt",
                        str(receipt),
                        "--authority-receipt-sha256",
                        receipt_pin,
                        "--output-directory",
                        str(output),
                    ],
                    env={"PATH": str(root / "no-programs")},
                    capture_output=True,
                    timeout=45,
                    check=False,
                )
                return result, output

            operator_config = {
                "schema": "coverage-operator-stage-config/1",
                **{name: stage[name] for name in ("stage_uuid", "packet_stage_uuid", "stage_kind", "source_revision")},
                "forbidden_stage_uuids": [],
                "candidate_base_url": endpoint,
                "paths": {
                    "protocol": str(protocol),
                    "cohorts": str(cohorts),
                    "qualified_source_closure": str(closure),
                    "candidate_identity": str(candidate),
                },
                "saved_origin": {
                    **dataclasses.asdict(origin),
                    "collection_directory": str(collection),
                    "capture_stage_directory": str(capture),
                    "operation_runner_source_sidecar": str(origin.operation_runner_source_sidecar),
                },
            }
            result, output = run("verified", configuration=operator_config)
            self.assertEqual(result.returncode, 0, result.stderr.decode())
            self.assertEqual((output / "import-receipt.json").read_bytes(), oracle.import_receipt_bytes)
            self.assertEqual((output / "capture-manifest.json").read_bytes(), oracle.capture_manifest_bytes)
            self.assertEqual((output / "capture-inventory.json").read_bytes(), oracle.capture_inventory_bytes)
            expected = dict(oracle.pipeline_inputs)
            expected.pop("capture_manifest_bytes")
            self.assertEqual((output / "pipeline-inputs.json").read_bytes(), saved._canonical(expected))
            self.assertEqual((output / "import-reference.json").read_bytes(), oracle_reference)
            for name, raw in oracle.context_artifacts.items():
                self.assertEqual((output / name).read_bytes(), raw)
            self.assertEqual(saved.package_sha256(collection, capture), package)
            normalized, normalized_output = run("typed")
            self.assertEqual(normalized.returncode, 0, normalized.stderr.decode())
            self.assertEqual(
                {path.name: path.read_bytes() for path in output.iterdir()},
                {path.name: path.read_bytes() for path in normalized_output.iterdir()},
            )

            result, output = run("wrong-permit", receipt_pin="0" * 64)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(output.exists())
            confirmation = config | {"stage": stage | {"stage_kind": "confirmation"}}
            result, output = run("confirmation", configuration=confirmation)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(output.exists())
            body = capture / "source-0002/response.bin"
            original = body.read_bytes()
            _write_private(body, original + b"tampered")
            result, output = run("tampered")
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(output.exists())
            body.unlink()
            result, output = run("missing")
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
