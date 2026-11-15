"""Pure owned fixtures exercise the consumer boundary before physical effects."""
from __future__ import annotations

import copy
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

import delegation_contract as dc
import handoff


class GateTests(unittest.TestCase):
    def test_model_cannot_substitute_named_delivery_target(self):
        self.authority.update(purpose='delivery',delivery_id='DEL-READY')
        self.contract.update(purpose='delivery',delivery_id='DEL-OTHER')
        self.rewrite_authority()
        self.assert_blocked('issuer_delivery_target_conflict')

    def test_actual_managed_style_change_denies_zero_callbacks_until_new_verified_baseline(self):
        style='repo/window/ui/composer.slint';accepted=b'export component Composer { background: #fff; }\n'
        self.write(style,accepted)
        manifest=dict(schema='fractal.production-footprint.v1',source_pin='a'*40,files=[dict(path=style,kind='text-lf',sha256=dc.sha(accepted))])
        manifest_sha=self.write('dev/sol/production.json',manifest)
        self.source.update(scope_references=True,current=dict(runtime_source='a'*40,production_footprint_required=True,production_footprint_id='ROOT-production'),phases=[],decisions=[],
            phase_outputs=[dict(id='W',consumer_paths=['repo/window'],acceptance_id='ROOT-stage')],
            phase_gates=[dict(phase_id=phase,output_ids=['W'],decision_ids=[],consumer_paths=['repo/window'],acceptance_id='ROOT-stage') for phase in ['P1','P2']],
            evidence=[dict(id='observed',consumer_observed=True),dict(id='ROOT-stage',proof_pins=[dict(path='input.txt',sha256=dc.sha((self.root/'input.txt').read_bytes()))],
                acceptance=dict(verdict='accepted',subject_ids=['W','P1','P2'],mandatory_remaining=[],consumer_paths=['repo/window'],source_pin='a'*40,outcome_evidence_ids=['observed'])),
                dict(id='ROOT-production',kind='root_exact_scoped_acceptance',production_footprint=dict(path='dev/sol/production.json',sha256=manifest_sha))])
        self.authority['purpose']='dependent-assignment';self.contract['purpose']='dependent-assignment'
        self.authority['verification_paths']=['dev/sol/production.json',style];self.contract['verification_paths']=['dev/sol/production.json',style]
        self.authority['canonical']['sha256']=self.write('project.json',self.source);self.contract['canonical']=copy.deepcopy(self.authority['canonical'])
        self.rewrite_authority()
        paper=(self.root/'project.json').read_bytes();self.write(style,accepted.replace(b'#fff',b'#000'))
        self.assert_blocked('actual production consumer differs')
        self.assertEqual(paper,(self.root/'project.json').read_bytes())
        manifest['files'][0]['sha256']=dc.sha((self.root/style).read_bytes())
        self.source['evidence'][-1]['production_footprint']['sha256']=self.write('dev/sol/production.json',manifest)
        self.authority['canonical']['sha256']=self.write('project.json',self.source);self.contract['canonical']=copy.deepcopy(self.authority['canonical'])
        self.authority['revision']+=1;self.rewrite_authority()
        result=self.gate().run('owned-development',self.effect)
        self.assertEqual(result['stage'],'completed');self.assertEqual(self.calls,1)

    def test_verification_only_proof_is_not_shipped_as_model_snapshot(self):
        proof=b'owned machine hash evidence\n' * 15000
        (self.root/'repo').mkdir(exist_ok=True)
        proof_sha=self.write('dev/sol/large-proof.txt',proof)
        self.source.update(scope_references=True,current={'runtime_source':'a'*40},phases=[],decisions=[],
            phase_outputs=[dict(id='W',consumer_paths=['repo/execution'],acceptance_id='ROOT-ready')],
            phase_gates=[dict(phase_id=phase,output_ids=['W'],decision_ids=[],consumer_paths=['repo/execution'],acceptance_id='ROOT-ready') for phase in ['P1','P2']],
            evidence=[dict(id='observed',consumer_observed=True),dict(id='ROOT-ready',proof_pins=[dict(path='dev/sol/large-proof.txt',sha256=proof_sha)],
                acceptance=dict(verdict='accepted',subject_ids=['W','P1','P2'],mandatory_remaining=[],consumer_paths=['repo/execution'],source_pin='a'*40,outcome_evidence_ids=['observed']))])
        self.authority['canonical']['sha256']=self.write('project.json',self.source)
        self.contract['canonical']=copy.deepcopy(self.authority['canonical'])
        self.authority['purpose']='dependent-assignment';self.contract['purpose']='dependent-assignment'
        self.authority['verification_paths']=['dev/sol/large-proof.txt']
        self.contract['verification_paths']=['dev/sol/large-proof.txt']
        self.rewrite_authority()
        gate=self.gate()
        self.assertNotIn('owned machine hash evidence',gate.verified['snapshot_text'])
        result=gate.run('owned-development',self.effect)
        self.assertEqual(result['stage'],'completed')

    def test_capsule_cannot_add_machine_verification_read_scope(self):
        self.contract['verification_paths']=['alternate-proof.txt']
        self.rewrite_contract()
        self.assert_blocked('scope_expansion_verification_paths')

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="delegation-gate-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        (self.root / "receipts").mkdir()
        self.source = {"schema": "fractal.project.truth.v1", "requirements": [
            {"id": "C01", "criterion": "Continue the accepted logical goal"},
            {"id": "H07", "criterion": "Observe actual delivery and use"}],
            "invariants": [{"id": "I-BOUNDARIES", "text": "No extra rights"}]}
        source_sha = self.write("project.json", self.source)
        self.write("input.txt", b"Accepted current review input\n")
        self.authority = {"schema": dc.AUTHORITY, "id": "root-goal", "revision": 56,
            "state": "active", "canonical": {"path": "project.json", "sha256": source_sha},
            "goal": {"id": "close-current-audit", "text": "Verify the accepted work"},
            "requirement_ids": ["C01", "H07"], "invariant_ids": ["I-BOUNDARIES"],
            "constraints": ["Owned fixtures only", "No native model calls"],
            "read_paths": ["project.json", "input.txt"], "effect_paths": ["effect.txt"],
            "actions": ["read-review", "owned-development", "native-launch"],
            "purpose": "repair",
            "expected_result": "Scoped evidence for independent review", "receipt_dir": "receipts"}
        self.authority_sha = self.write("authority.json", self.authority)
        self.contract = {k: copy.deepcopy(self.authority[k]) for k in (
            "canonical", "goal", "requirement_ids", "invariant_ids", "constraints",
            "read_paths", "effect_paths", "actions", "expected_result", "purpose")}
        self.contract.update(schema=dc.CONTRACT, id="review-capsule", consumer="fixture-consumer",
            authority_sha256=self.authority_sha, parent_sha256=None,
            delivery={"state": "delivered", "consumer": "fixture-consumer", "notice_id": "owned-test-delivery-56"})
        self.contract_sha = self.write("contract.json", self.contract)
        self.pack()
        self.calls = 0

    def write(self, rel, value):
        if isinstance(value, bytes):
            raw = value
        else:
            raw = json.dumps(value, ensure_ascii=False, sort_keys=True, indent=2).encode("utf-8")
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(raw)
        return dc.sha(raw)

    def pack(self, sources=None, consumer="fixture-consumer"):
        spec = handoff._validate_spec({"schema": handoff.SPEC_SCHEMA,
            "consumer": consumer, "owner": "fixture-issuer", "cleanup_event": "temporary-test-end",
            "sources": [{"path": p, "mode": "live", "role": "primary"}
                        for p in (sources or ["input.txt"])]})
        self.packet = handoff._pack(str(self.root), spec)
        self.write("packet.json", self.packet)

    def rewrite_contract(self):
        self.contract_sha = self.write("contract.json", self.contract)

    def rewrite_authority(self):
        self.authority_sha = self.write("authority.json", self.authority)
        self.contract["authority_sha256"] = self.authority_sha
        self.rewrite_contract()

    def gate(self, **kwargs):
        args = dict(root=str(self.root), authority="authority.json", authority_sha256=self.authority_sha,
                    contract="contract.json", contract_sha256=self.contract_sha,
                    consumer=self.contract["consumer"], packet="packet.json")
        args.update(kwargs)
        return dc.ConsumerGate(**args)

    def effect(self, payload):
        self.calls += 1
        need_text = payload["snapshot"]
        self.assertIn("Accepted current review input", need_text)
        self.assertEqual(payload["source"]["requirements"][0]["id"], "C01")
        value = b"Implemented bounded effect\n"
        effect_sha = self.write("effect.txt", value)
        return {"result": "Fixture effect completed", "evidence": [{"path": "effect.txt", "sha256": effect_sha}]}

    def assert_blocked(self, cause, **kwargs):
        with self.assertRaisesRegex((dc.Refused, handoff.HandoffError), cause):
            self.gate(**kwargs).run("owned-development", self.effect)
        self.assertEqual(self.calls, 0)
        self.assertFalse((self.root / "effect.txt").exists())
        self.assertEqual(list((self.root / "receipts").glob("*.started.json")), [])

    def test_actual_consumer_receives_exact_input_before_effect_and_acceptance(self):
        gate = self.gate()
        def consuming(payload):
            self.assertTrue(gate._exists("received"))
            self.assertTrue(gate._exists("started"))
            return self.effect(payload)
        completion = gate.run("owned-development", consuming)
        self.assertEqual(self.calls, 1)
        self.assertEqual(completion["stage"], "completed")
        self.assertTrue(completion["acceptance"].startswith("not-accepted"))
        raw = (self.root / (gate.prefix + ".completed.json")).read_bytes()
        accepted = gate.accept(reviewer="independent-root", completion_sha256=dc.sha(raw),
                               evidence=completion["result"]["evidence"], verdict="accepted")
        self.assertEqual(accepted["verdict"], "accepted")

    def test_saved_lease55_assignment_without_notice_never_executes(self):
        self.contract["delivery"] = {"state": "assigned", "consumer": "fixture-consumer", "notice_id": ""}
        self.rewrite_contract()
        self.assert_blocked("assignment_not_delivered")

    def test_dependent_issue_really_refuses_unclosed_phase_before_effect(self):
        self.source.update(evidence=[],current={'runtime_source':'a'*40},phase_gates=[],phases=[])
        self.authority['canonical']['sha256']=self.write('project.json',self.source)
        self.contract['canonical']=copy.deepcopy(self.authority['canonical'])
        self.authority['purpose']='dependent-assignment'
        self.contract['purpose']='dependent-assignment'
        self.rewrite_authority()
        self.assert_blocked('unclosed_phase_prerequisite')

    def test_model_capsule_cannot_choose_repair_purpose_for_issuer(self):
        self.authority['purpose']='dependent-assignment'
        self.rewrite_authority()
        self.assert_blocked('issuer_purpose_conflict')

    def test_owned_development_without_issuer_purpose_is_not_implicitly_repair(self):
        del self.authority['purpose'];del self.contract['purpose']
        self.rewrite_authority()
        self.assert_blocked('missing_issuer_purpose')

    def test_cancelled56_intent_never_replays55(self):
        self.authority["state"] = "cancelled"
        self.rewrite_authority()
        self.assert_blocked("inactive_authority")

    def test_source_changed_since_issuance_is_blocked_before_effect(self):
        self.write("project.json", {**self.source, "changed": True})
        self.assert_blocked("stale_canonical_source")

    def test_stale_authority_revision_is_blocked(self):
        self.write("authority.json", {**self.authority, "revision": 57})
        self.assert_blocked("stale_authority")

    def test_stale_capsule_expected_pin_is_blocked(self):
        self.write("contract.json", {**self.contract, "id": "old-capsule"})
        self.assert_blocked("stale_contract")

    def test_alternate_truth_is_rejected_without_opening_it(self):
        self.write("alternate.json", b"Must never be consumed")
        self.contract["canonical"]["path"] = "alternate.json"
        self.rewrite_contract()
        original = handoff._read_live_source
        reads = []
        def observed(root, rel, limit):
            reads.append(rel)
            return original(root, rel, limit)
        with mock.patch.object(handoff, "_read_live_source", observed):
            self.assert_blocked("alternate_canonical_source")
        self.assertNotIn("alternate.json", reads)

    def test_extra_native_input_is_rejected_without_opening_it(self):
        self.write("extra.txt", b"Do not read this alternate input")
        self.pack(["input.txt", "extra.txt"])
        original = handoff._read_live_source
        reads = []
        def observed(root, rel, limit):
            reads.append(rel)
            return original(root, rel, limit)
        with mock.patch.object(handoff, "_read_live_source", observed):
            self.assert_blocked("input_scope_conflict")
        self.assertNotIn("extra.txt", reads)

    def test_stale_handoff_live_input_is_blocked(self):
        self.write("input.txt", b"Different newer input\n")
        self.assert_blocked("live source changed since pack")

    def test_unknown_requirement_is_blocked(self):
        self.authority["requirement_ids"].append("C99")
        self.contract["requirement_ids"].append("C99")
        self.rewrite_authority()
        self.assert_blocked("unknown_requirement")

    def test_unknown_invariant_is_blocked(self):
        self.authority["invariant_ids"].append("I-UNKNOWN")
        self.contract["invariant_ids"].append("I-UNKNOWN")
        self.rewrite_authority()
        self.assert_blocked("unknown_invariant")

    def test_goal_conflict_is_blocked(self):
        self.contract["goal"]["text"] = "Different semantic goal"
        self.rewrite_contract()
        self.assert_blocked("goal_conflict")

    def test_constraint_loss_is_blocked(self):
        self.contract["constraints"].pop()
        self.rewrite_contract()
        self.assert_blocked("lost_mandatory_constraint")

    def test_extra_effect_right_is_blocked_before_effect(self):
        self.contract["effect_paths"].append("outside.txt")
        self.rewrite_contract()
        self.assert_blocked("scope_expansion_effect_paths")

    def test_extra_action_is_blocked_before_effect(self):
        self.authority["actions"] = ["read-review"]
        self.rewrite_authority()
        self.assert_blocked("scope_expansion_actions")

    def test_hardlinked_canonical_source_is_not_consumed(self):
        alias = self.root / "source-alias.json"
        os.link(self.root / "project.json", alias)
        self.assert_blocked("hardlink")

    def test_duplicate_json_control_key_is_refused(self):
        raw = (self.root / "authority.json").read_bytes()
        raw = raw.replace(b'"revision": 56', b'"revision": 56, "revision": 57')
        self.authority_sha = self.write("authority.json", raw)
        self.contract["authority_sha256"] = self.authority_sha
        self.rewrite_contract()
        self.assert_blocked("repeats a JSON object key")

    def test_wrong_consumer_is_blocked(self):
        self.assert_blocked("wrong_consumer", consumer="unintended-worker")

    def test_wrong_delivery_consumer_is_blocked(self):
        self.contract["delivery"]["consumer"] = "other"
        self.rewrite_contract()
        self.assert_blocked("wrong_delivery_consumer")

    def test_protected_source_is_blocked_before_open(self):
        self.contract["read_paths"].append("history/record.json")
        self.rewrite_contract()
        self.assert_blocked("protected_path")

    def test_path_escape_is_blocked(self):
        self.contract["effect_paths"] = ["../outside.txt"]
        self.rewrite_contract()
        self.assert_blocked("empty.*component")

    def test_unverified_native_launcher_is_blocked_before_callback(self):
        with self.assertRaisesRegex(dc.Refused, "native_input_effect_boundary_unverified"):
            self.gate().run("native-launch", self.effect)
        self.assertEqual(self.calls, 0)
        self.assertEqual(list((self.root / "receipts").iterdir()), [])

    def test_nested_scope_subset_executes(self):
        parent = copy.deepcopy(self.contract)
        self.write("parent.json", parent)
        self.contract.update(consumer="nested-worker", parent_sha256=dc.sha(dc.encoded(parent)))
        self.contract["requirement_ids"] = ["C01"]
        self.contract["actions"] = ["owned-development"]
        self.contract["delivery"]["consumer"] = "nested-worker"
        self.rewrite_contract()
        self.pack(consumer="nested-worker")
        result = self.gate(parents=["parent.json"]).run("owned-development", self.effect)
        self.assertEqual(result["stage"], "completed")

    def test_nested_reexpansion_from_narrow_parent_is_blocked(self):
        parent = copy.deepcopy(self.contract)
        parent["actions"] = ["read-review"]
        self.write("parent.json", parent)
        self.contract.update(consumer="nested-worker", parent_sha256=dc.sha(dc.encoded(parent)))
        self.contract["delivery"]["consumer"] = "nested-worker"
        self.rewrite_contract()
        self.assert_blocked("scope_expansion_actions", parents=["parent.json"])

    def test_nested_stale_parent_source_is_blocked(self):
        parent = copy.deepcopy(self.contract)
        parent["canonical"]["path"] = "alternate.json"
        self.write("parent.json", parent)
        self.contract["parent_sha256"] = dc.sha(dc.encoded(parent))
        self.rewrite_contract()
        self.assert_blocked("alternate_canonical_source", parents=["parent.json"])

    def test_started_unknown_attempt_is_not_replayed(self):
        gate = self.gate()
        def crash(payload):
            self.calls += 1
            self.write("effect.txt", b"Effect may have happened")
            raise RuntimeError("owned fixture interruption")
        with self.assertRaises(RuntimeError):
            gate.run("owned-development", crash)
        self.assertTrue(gate._exists("started"))
        self.assertFalse(gate._exists("completed"))
        with self.assertRaisesRegex(dc.Refused, "reconcile_before_repeat"):
            self.gate().run("owned-development", self.effect)
        self.assertEqual(self.calls, 1)

    def test_completed_attempt_is_not_replayed(self):
        self.gate().run("owned-development", self.effect)
        with self.assertRaisesRegex(dc.Refused, "reconcile_before_repeat"):
            self.gate().run("owned-development", self.effect)
        self.assertEqual(self.calls, 1)

    def test_bad_evidence_cannot_be_completed_or_accepted(self):
        gate = self.gate()
        def bad(payload):
            result = self.effect(payload)
            result["evidence"][0]["sha256"] = "0" * 64
            return result
        with self.assertRaisesRegex(dc.Refused, "evidence_mismatch"):
            gate.run("owned-development", bad)
        self.assertFalse(gate._exists("completed"))

    def test_inputs_changing_during_action_leave_unknown_outcome(self):
        gate = self.gate()
        def changed(payload):
            result = self.effect(payload)
            self.write("input.txt", b"Source changed during execution")
            return result
        with self.assertRaises(handoff.HandoffError):
            gate.run("owned-development", changed)
        self.assertTrue(gate._exists("started"))
        self.assertFalse(gate._exists("completed"))

    def test_stale_evidence_cannot_be_accepted(self):
        gate = self.gate()
        completion = gate.run("owned-development", self.effect)
        completion_sha = dc.sha((self.root / (gate.prefix + ".completed.json")).read_bytes())
        self.write("effect.txt", b"Changed after completion")
        with self.assertRaisesRegex(dc.Refused, "stale_acceptance_evidence"):
            gate.accept(reviewer="root", completion_sha256=completion_sha,
                        evidence=completion["result"]["evidence"], verdict="accepted")

    def test_cli_is_actual_fixed_read_consumer(self):
        proc = subprocess.run([sys.executable, "-B", str(Path(dc.__file__)),
            "--root", str(self.root), "--authority", "authority.json",
            "--authority-sha256", self.authority_sha, "--contract", "contract.json",
            "--contract-sha256", self.contract_sha, "--consumer", "fixture-consumer",
            "--packet", "packet.json"], capture_output=True,
            env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1", "PYTHONIOENCODING": "utf-8"}, timeout=30)
        self.assertEqual(proc.returncode, 0, proc.stderr.decode("utf-8"))
        completion = json.loads(proc.stdout)
        self.assertEqual(completion["stage"], "completed")
        self.assertIn("Obligations consumed for review", completion["result"]["result"])
        self.assertFalse((self.root / "effect.txt").exists())


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    unittest.main()
