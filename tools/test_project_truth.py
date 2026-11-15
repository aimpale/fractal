"""Finite, isolated tests for truth validation and generated-view ownership."""
from __future__ import annotations

import copy
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

TOOL = Path(__file__).with_name("project_truth.py")
spec = importlib.util.spec_from_file_location("project_truth", TOOL)
truth = importlib.util.module_from_spec(spec)
spec.loader.exec_module(truth)
QA_ROOT = TOOL.parents[2] / "dev" / "sol" / "truth-audit-20261114" / "qa-fixtures"


def fixture():
    reqs = []
    for rid in sorted(truth.BASE_IDS):
        reqs.append({"id": rid, "kind": "hypothesis" if rid.startswith("H") else "capability",
                     "label": "Useful outcome " + rid, "source_refs": ["S-plan"],
                     "source_status_markers": ["H" if rid.startswith("H") else "D"],
                     "criterion": "A consumer performs the expected action; refusal stays visible.",
                     "producer": "execution owner", "consumer": "actual user/adapter",
                     "phase_ids": ["P1"], "depends_on": [], "accepted_scope": [],
                     "remaining_scope": ["Connect and verify this scoped consumer"],
                     "evidence_ids": [], "debt_ids": [], "invariant_ids": ["I-rights"],
                     "state": "deferred" if rid.startswith("H") else "planned"})
    return {
        "schema": truth.SCHEMA, "updated": "2026-11-14T20:00:00Z",
        "project": {"name": "Fractal fixture", "purpose": "Continue useful work with preserved rights."},
        "sources": [{"id": "S-plan", "kind": "user_requirement", "ref": "recorded:plan", "scope": "fixture only"}],
        "definitions": [{"id": "DEF-product", "path": "repo/PRODUCT.md", "title": "Stable foundation",
                         "scope": "agnostic product definition", "text": "# Stable foundation\n\nPreserve meaning and rights.\n"}],
        "requirements": reqs,
        "phases": [{"id": f"P{i}", "title": f"Phase {i}", "intent": "Deliver an independently checked increment.", "depends_on": []} for i in range(13)],
        "invariants": [{"id": "I-rights", "text": "A returned reference never grants user authority.",
                        "requirement_ids": ["C05"], "consumer_paths": ["repo/execution/src/host.rs"],
                        "verification": "Reject forged authority before Issue.", "evidence_ids": ["E-checked"]}],
        "evidence": [{"id": "E-checked", "kind": "independent_review", "scope": "fixture positive and refusal paths",
                      "source_commit": "a" * 40, "paths": ["dev/sol/truth-audit-20261114/proof.md"],
                      "verdict": "accepted", "limits": "No model run or global semantics claim.", "checks": ["positive", "negative"]}],
        "dependencies": [{"id": "D-definition", "source": "DEF-product", "consumers": ["C05", "repo/execution/src/host.rs"],
                          "condition": "Rights or origin changes", "verification": "Inspect the affected production seam.",
                          "requirement_ids": ["C05"], "legacy_evidence_text": "STALE-OLD-STATUS-MUST-NOT-RENDER"}],
        "debts": [{"id": "DEBT-UI", "title": "Verify useful UI", "kind": "verification", "status": "open",
                   "requirement_ids": ["C05"], "depends_on": ["P1"], "evidence_ids": [],
                   "reason": "Production convenience not yet accepted.", "closure": "Observe the declared user path.", "owner": "Root"}],
        "workstreams": [{"id": "WS-ui", "title": "UI", "status": "candidate", "owner": "UI owner",
                         "branch": "fixture/ui", "base": "b" * 40, "candidate": "c" * 40,
                         "scope": "window", "request": "Accept bounded candidate", "evidence_ids": ["E-checked"], "debt_ids": ["DEBT-UI"]}],
        "deliveries": [{"id": "DEL-base", "source_commit": "a" * 40, "status": "technical_preview",
                        "package": "fixture package", "shortcut": "fixture shortcut", "home": "owned fixture only",
                        "evidence_ids": ["E-checked"], "limits": "Usability remains open."}],
        "current": {"active_task": "repo/tasks/current.md", "summary": "A bounded technical preview, UX still open.",
                    "delivery_id": "DEL-base", "workstream_ids": ["WS-ui"], "next_steps": ["Accept one candidate."],
                    "parallel": ["Independent Python migration"], "protected": ["No live data or protected profiles."],
                    "main": "d" * 40, "cargo_ledger": "dev/sol/truth-audit-20261114/fixture-ledger.json"},
        "plan_sections": [{"title": "Architecture", "text": "One owner per mutable resource; no automatic replay of unknown effects."}],
        "views": [{"path": "repo/PRODUCT.md", "renderer": "definition", "definition_id": "DEF-product"},
                  {"path": "repo/PROJECT.md", "renderer": "overview"}, {"path": "repo/NEXT.md", "renderer": "next"},
                  {"path": "dev/DEBTS.md", "renderer": "debts"}, {"path": "repo/DEPENDENCIES.md", "renderer": "dependencies"},
                  {"path": "repo/OBLIGATIONS.md", "renderer": "obligations"}, {"path": "dev/sol/PLAN.md", "renderer": "plan"},
                  {"path": "dev/sol/COVERAGE.md", "renderer": "coverage_md"}, {"path": "dev/sol/coverage.json", "renderer": "coverage_json"},
                  {"path": "dev/sol/STATE.md", "renderer": "state"}, {"path": "dev/sol/RESUME.md", "renderer": "resume"},
                  {"path": "dev/sol/START.md", "renderer": "start"}]
    }


def stage_fixture(data):
    data['current']['runtime_source']='a'*40
    data['evidence'][0]['consumer_observed']=True
    data['phase_outputs']=[dict(id='OUT-WARM',phase_id='P1',requirement_ids=['C09'],source_refs=['S-plan'],
        criterion='Native cold/warm same-pin measurement and exact binding consumer.',consumer_paths=['repo/execution'],
        evidence_ids=['E-checked'],acceptance_id='E-root-stage')]
    data['decisions']=[dict(id='DEC-stack',requirement_ids=['H01'],phase_ids=['P1'],source_refs=['S-plan'],
        question='Retain baseline or change on observed bottleneck?',consumer_paths=['repo/execution'],verification_ids=['E-checked'],
        conclusion='Observed useful baseline consumer with measured scope.',choice='retain',reason='Measured current useful result; no unsupported benefit inferred.',
        condition='Revisit actual changed bottleneck',effect_ids=['E-checked'],acceptance_id='E-root-stage',alternatives=['existing baseline','typed async candidate'])]
    data['phase_gates']=[dict(id='GATE-P1',phase_id='P1',output_ids=['OUT-WARM'],decision_ids=['DEC-stack'],consumer_paths=['repo/execution'],acceptance_id='E-root-stage'),
                         dict(id='GATE-P2',phase_id='P2',output_ids=['OUT-WARM'],decision_ids=[],consumer_paths=['repo/execution'],acceptance_id='E-root-stage')]
    data['evidence'].append(dict(id='E-root-stage',kind='independent_scoped_acceptance',scope='Fixture exact stage consumer',source_commit='a'*40,
        paths=['repo/tasks/current.md'],verdict='accepted',limits='Fixture only',checks=[],acceptance=dict(
        subject_ids=['OUT-WARM','DEC-stack','P1','P2'],consumer_paths=['repo/execution'],source_pin='a'*40,verdict='accepted',
        scope='Exact measured stage scope',mandatory_remaining=[],verification_ids=['E-checked'],outcome_evidence_ids=['E-checked'],reviewer='Independent Root fixture',source_refs=['S-plan'])))
    return data


class TruthTests(unittest.TestCase):
    def test_readonly_named_package_proof_accepts_then_tamper_and_outside_refuse_without_writes(self):
        self.run_truth(write=True)
        rel='dev/window-prototype/Fractal-ready-20261115/manifest.json'
        package=self.workspace/rel;package.parent.mkdir(parents=True);raw=b'{"reviewed":"two owned executables"}\n';package.write_bytes(raw)
        receipt=dict(schema='fractal.root.scoped-acceptance.v1',id='ROOT-owned-package',reviewer='Root fixture',decision='accepted',subject_ids=['E-checked'],
            scope='Reviewed named package metadata',usable_for=['owned package proof'],proof_pins=[dict(path=rel,sha256=truth.digest(raw))],whole_phase_closed=False,
            closes=[],leaves_open=[],limits=['No extra write namespace or executable payload'],next_action='Apply scoped result')
        file=self.workspace/'dev/sol/package-accept.json';file.parent.mkdir(parents=True,exist_ok=True);file.write_text(json.dumps(receipt),encoding='utf-8')
        sha=truth.digest(file.read_bytes());before={p:p.read_bytes() for p in self.workspace.rglob('*') if p.is_file() and p!=package}
        package.write_bytes(b'{"unreviewed":"different"}\n')
        with self.assertRaisesRegex(truth.TruthError,'stale acceptance proof'):
            truth.accept_receipt(self.repo,'project.json','dev/sol/package-accept.json',sha)
        self.assertEqual(before,{p:p.read_bytes() for p in before})
        package.write_bytes(raw)
        self.assertTrue(truth.accept_receipt(self.repo,'project.json','dev/sol/package-accept.json',sha)['ok'])
        layout=truth.Layout(self.repo)
        self.assertEqual(truth.proof_bytes(layout,rel),raw)
        for unsafe in ['../outside.json','dev/window-prototype/Fractal-ready-20261115/profiles/manifest.json',
                       'dev/window-prototype/Fractal-p1p2-data-20261114/manifest.json','dev/window-prototype/Fractal-ready-20261115/fractal.exe']:
            with self.subTest(unsafe=unsafe),self.assertRaises(truth.TruthError):truth.proof_bytes(layout,unsafe)

    def test_actual_named_runtime_asset_drift_is_guarded_with_same_source_pin(self):
        source,exe,manifest=self.production_fixture()
        asset=self.repo/'window/ui/assets/symbol.svg';asset.parent.mkdir(parents=True)
        asset.write_bytes(b'<svg><path fill="#fff"/></svg>\n')
        font=self.repo/'window/ui/assets/font.ttf';font.write_bytes(b'owned-font-binary\x00')
        for file,kind in [(asset,'text-lf'),(font,'binary')]:
            manifest['files'].append(dict(path='repo/'+file.relative_to(self.repo).as_posix(),kind=kind,sha256=truth.digest(file.read_bytes())))
        file=self.workspace/'dev/sol/production.json';file.write_text(json.dumps(manifest),encoding='utf-8')
        next(x for x in self.data['evidence'] if x['id']=='ROOT-production-fixture')['production_footprint']['sha256']=truth.digest(file.read_bytes())
        self.save();self.run_truth(write=True)
        self.assertTrue(self.production_check()['ok'])
        paper=(self.repo/'project.json').read_bytes()
        asset.write_bytes(asset.read_bytes().replace(b'#fff',b'#000'))
        self.assertFalse(truth.admission(self.data,'dependent-assignment',production_check=self.production_check)['allowed'])
        self.assertEqual(paper,(self.repo/'project.json').read_bytes())

    def preview_fixture(self):
        source,exe,manifest=self.production_fixture()
        for gate in self.data['phase_gates']:gate['acceptance_id']=None
        package='dev/sol/owned/candidate'
        for name,raw in [('fractal-window.exe',b'MZ-owned-window'),('manifest.json',b'{"owned":"package"}\n')]:
            target=self.workspace/package/name;target.write_bytes(raw)
            manifest['files'].append(dict(path=package+'/'+name,kind='binary',sha256=truth.digest(raw)))
        file=self.workspace/'dev/sol/production.json';file.write_text(json.dumps(manifest),encoding='utf-8')
        event=next(x for x in self.data['evidence'] if x['id']=='ROOT-production-fixture')
        event['production_footprint']['sha256']=truth.digest(file.read_bytes());event['accepted_delivery_ids']=['DEL-READY']
        self.data['deliveries'].append(dict(id='DEL-READY',source_commit='a'*40,status='accepted_technical_preview_not_installed',package=package,
            shortcut=None,home=None,evidence_ids=['E-checked'],limits='No whole phase/user trial',acceptance_id='ROOT-production-fixture',
            required_output_ids=[],required_acceptance_ids=['ROOT-production-fixture'],required_debt_ids=[]))
        self.save();self.run_truth(write=True)

    def test_named_accepted_technical_preview_does_not_wait_for_whole_phase_or_user_trial(self):
        self.preview_fixture()
        self.assertFalse(truth.admission(self.data,'delivery',production_check=self.production_check)['allowed'])
        result=truth.admission(self.data,'delivery',delivery_id='DEL-READY',production_check=self.production_check)
        self.assertTrue(result['allowed']);self.assertFalse(result['whole_phase_closed'])

    def test_named_preview_unknown_missing_footprint_and_unaccepted_result_deny(self):
        self.preview_fixture()
        self.assertFalse(truth.admission(self.data,'delivery',delivery_id='UNKNOWN',production_check=self.production_check)['allowed'])
        delivery=self.data['deliveries'][-1];delivery['required_acceptance_ids']=['E-checked']
        self.assertFalse(truth.admission(self.data,'delivery',delivery_id='DEL-READY',production_check=self.production_check)['allowed'])
        delivery['required_acceptance_ids']=[];del self.data['current']['production_footprint_id']
        self.assertFalse(truth.admission(self.data,'delivery',delivery_id='DEL-READY',production_check=self.production_check)['allowed'])

    def production_fixture(self):
        stage_fixture(self.data)
        source=self.repo/'window/ui/composer.slint';source.parent.mkdir(parents=True,exist_ok=True)
        source.write_bytes(b'export component Composer {\n background: #fff;\n}\n')
        exe=self.workspace/'dev/sol/owned/candidate/fractal.exe';exe.parent.mkdir(parents=True,exist_ok=True);exe.write_bytes(b'MZ-owned-accepted-binary\x00')
        manifest=dict(schema='fractal.production-footprint.v1',source_pin='a'*40,files=[
            dict(path='repo/window/ui/composer.slint',kind='text-lf',sha256=truth.digest(source.read_bytes())),
            dict(path='dev/sol/owned/candidate/fractal.exe',kind='binary',sha256=truth.digest(exe.read_bytes()))])
        file=self.workspace/'dev/sol/production.json';file.write_text(json.dumps(manifest),encoding='utf-8')
        self.data['current'].update(production_footprint_required=True,production_footprint_id='ROOT-production-fixture')
        self.data['evidence'].append(dict(id='ROOT-production-fixture',kind='root_exact_scoped_acceptance',scope='Reviewed production fixture',source_commit='a'*40,
            paths=['dev/sol/production.json'],verdict='accepted',limits='Fixture only',usable_for=['owned source consumer'],whole_phase_closed=False,checks=[],
            production_footprint=dict(path='dev/sol/production.json',sha256=truth.digest(file.read_bytes()))))
        self.save();self.run_truth(write=True)
        return source,exe,manifest

    def production_check(self):
        layout=truth.Layout(self.repo)
        return truth.production_status(self.data,lambda ref:truth.read_bytes(layout.path(ref)),lambda ref,kind:truth.footprint_digest(layout,ref,kind,self.data))

    def test_actual_style_damage_with_same_paper_pin_denies_without_writes_then_new_baseline_allows(self):
        source,exe,manifest=self.production_fixture()
        self.assertTrue(truth.admission(self.data,'dependent-assignment',production_check=self.production_check)['allowed'])
        before={p:p.read_bytes() for p in self.workspace.rglob('*') if p.is_file() and p!=source}
        source.write_bytes(source.read_bytes().replace(b'#fff',b'#000'))
        self.assertFalse(truth.admission(self.data,'delivery',production_check=self.production_check)['allowed'])
        self.assertFalse(self.run_truth()['ok'])
        self.assertEqual(before,{p:p.read_bytes() for p in before})
        manifest['files'][0]['sha256']=truth.digest(source.read_bytes())
        file=self.workspace/'dev/sol/production-reviewed.json';file.write_text(json.dumps(manifest),encoding='utf-8')
        receipt=dict(schema='fractal.root.scoped-acceptance.v1',id='ROOT-new-reviewed-production',reviewer='Root fixture',decision='accepted',subject_ids=['E-checked'],
            scope='New reviewed source/outcome baseline',usable_for=['owned current consumer'],proof_pins=[dict(path='dev/sol/production-reviewed.json',sha256=truth.digest(file.read_bytes()))],
            production_footprint=dict(path='dev/sol/production-reviewed.json',sha256=truth.digest(file.read_bytes())),whole_phase_closed=False,closes=[],leaves_open=[],limits=['No global fence'],next_action='Use reviewed baseline')
        issued=self.workspace/'dev/sol/production-accept.json';issued.write_text(json.dumps(receipt),encoding='utf-8')
        self.assertTrue(truth.accept_receipt(self.repo,'project.json','dev/sol/production-accept.json',truth.digest(issued.read_bytes()))['ok'])
        self.data=truth.read_json(self.repo/'project.json')
        self.assertTrue(truth.admission(self.data,'delivery',production_check=self.production_check)['allowed'])

    def test_production_footprint_ignores_docs_external_tests_and_normalizes_known_text_lf(self):
        source,exe,manifest=self.production_fixture()
        (self.repo/'README.md').write_text('Changed ordinary docs\n',encoding='utf-8')
        testfile=self.repo/'window/src/ux_tests.rs';testfile.parent.mkdir(parents=True);testfile.write_text('new tests only\n',encoding='utf-8')
        source.write_bytes(source.read_bytes().replace(b'\n',b'\r\n'))
        self.assertTrue(self.production_check()['ok'])
        self.assertTrue(self.run_truth()['ok'])
        exe.write_bytes(exe.read_bytes()+b'changed runtime')
        self.assertFalse(self.production_check()['ok'])

    def stage_receipt(self, subjects):
        proof=self.workspace/'dev/sol/scoped-stage-proof.txt'
        proof.parent.mkdir(parents=True,exist_ok=True);proof.write_bytes(b'Owned stage outcome\n')
        receipt=dict(schema='fractal.root.scoped-acceptance.v1',id='ROOT-single-stage-fixture',reviewer='Root fixture',decision='accepted',
            subject_ids=subjects,stage_subject_ids=subjects,source_pin='a'*40,mandatory_remaining=[],verification_ids=['E-checked'],outcome_evidence_ids=['E-checked'],
            scope='Exact existing stage output, not whole phase',usable_for=['named measured consumer'],proof_pins=[dict(path='dev/sol/scoped-stage-proof.txt',sha256=truth.digest(proof.read_bytes()))],
            whole_phase_closed=False,closes=[],leaves_open=['DEBT-UI'],limits=['No broader phase inference'],next_action='Use accepted output immediately')
        file=self.workspace/'dev/sol/stage-acceptance.json';file.write_text(json.dumps(receipt),encoding='utf-8')
        return file,truth.digest(file.read_bytes())

    def test_single_output_receipt_is_immediately_usable_without_whole_phase(self):
        stage_fixture(self.data)
        for gate in self.data['phase_gates']:gate['acceptance_id']=None
        self.data['phase_outputs'][0]['acceptance_id']=None
        self.data['decisions'][0].update(choice='open',acceptance_id=None)
        self.save();self.run_truth(write=True)
        file,sha=self.stage_receipt(['OUT-WARM'])
        result=truth.accept_receipt(self.repo,'project.json','dev/sol/stage-acceptance.json',sha)
        self.assertTrue(result['ok'])
        current=truth.read_json(self.repo/'project.json')
        self.assertEqual(current['phase_outputs'][0]['acceptance_id'],'ROOT-single-stage-fixture')
        self.assertFalse(truth.admission(current,'dependent-assignment')['allowed'])
        self.assertTrue(self.run_truth()['ok'])

    def test_phase_receipt_cannot_green_missing_mandatory_output_or_write_source(self):
        stage_fixture(self.data)
        for gate in self.data['phase_gates']:gate['acceptance_id']=None
        self.data['phase_outputs'][0]['acceptance_id']=None
        self.save();self.run_truth(write=True)
        file,sha=self.stage_receipt(['P1'])
        before={p:p.read_bytes() for p in self.workspace.rglob('*') if p.is_file()}
        with self.assertRaisesRegex(truth.TruthError,'phase completion refused'):
            truth.accept_receipt(self.repo,'project.json','dev/sol/stage-acceptance.json',sha)
        self.assertEqual(before,{p:p.read_bytes() for p in before})

    def test_phase_gate_admits_proven_scope_and_not_missing_mandatory_output(self):
        stage_fixture(self.data);self.save();self.run_truth(write=True)
        self.assertTrue(truth.admission(self.data,'dependent-assignment')['allowed'])
        outputs={p:p.read_bytes() for p in self.workspace.rglob('*') if p.is_file() and p.name!='project.json'}
        self.data['phase_outputs'][0]['acceptance_id']=None;self.save()
        with self.assertRaisesRegex(truth.TruthError,'phase completion refused'):
            self.run_truth(write=True)
        self.assertEqual(outputs,{p:p.read_bytes() for p in outputs})

    def test_phase_acceptance_rejects_no_effect_consumer_stale_pin_and_mandatory_remainder(self):
        for failure in ('consumer','stale','remaining'):
            self.data=stage_fixture(fixture())
            if failure=='consumer':self.data['evidence'][0]['consumer_observed']=False
            if failure=='stale':self.data['current']['runtime_source']='b'*40
            if failure=='remaining':self.data['evidence'][-1]['acceptance']['mandatory_remaining']=['Required native measurement missing']
            self.save()
            with self.assertRaisesRegex(truth.TruthError,'acceptance refused'):
                self.run_truth(write=True)
            self.assertFalse((self.repo/'project.outputs.json').exists())

    def test_hypothesis_defer_requires_applicable_condition_not_automatic_all_stack_build(self):
        stage_fixture(self.data)
        self.data['decisions'][0].update(choice='conditional_defer',condition='')
        self.rejected('deferred decision needs applicable explicit condition')
        self.data['decisions'][0]['condition']='No vector consumer selected; revisit if a verified vector task appears.'
        self.save();self.assertTrue(self.run_truth(write=True)['ok'])

    def test_honest_pending_gate_blocks_dependents_but_allows_authorized_repair(self):
        stage_fixture(self.data)
        for gate in self.data['phase_gates']:gate['acceptance_id']=None
        self.data['phase_outputs'][0]['acceptance_id']=None
        self.data['decisions'][0].update(choice='open',acceptance_id=None)
        self.save();self.assertTrue(self.run_truth(write=True)['ok'])
        self.assertFalse(truth.admission(self.data,'delivery')['allowed'])
        for purpose in ['repair','review','verify']:self.assertTrue(truth.admission(self.data,purpose)['allowed'])

    def test_fact_reference_update_needs_no_manual_scope_or_realization_copies(self):
        self.data['scope_references']=True
        for req in self.data['requirements']:
            req['remaining_scope']=[dict(criterion=True)]
        req=self.data['requirements'][0]
        req.update(accepted_scope=[dict(evidence_ids=['E-checked'],qualification='Exact fixture scope')],remaining_scope=[dict(debt_ids=['DEBT-UI'])],
                   evidence_ids=['E-checked'],debt_ids=['DEBT-UI'],state='partial')
        self.save();self.run_truth(write=True)
        before=copy.deepcopy(req)
        self.data['evidence'][0]['scope']='New observed consumer outcome, authored only here.'
        self.save();self.run_truth(write=True)
        self.assertEqual(before,req)
        view=(self.workspace/'dev/sol/COVERAGE.md').read_text(encoding='utf-8')
        self.assertEqual(view.count('New observed consumer outcome, authored only here.'),1)
        req['realization']=dict(status='bounded')
        self.save()
        with self.assertRaisesRegex(truth.TruthError,'realization must be derived'):
            self.run_truth(write=True)

    def test_scoped_receipt_immediately_applies_pinned_verdict_and_publishes(self):
        self.run_truth(write=True)
        proof=self.workspace/'dev/sol/owned-proof.txt';proof.parent.mkdir(parents=True,exist_ok=True);proof.write_bytes(b'Owned observed proof\n')
        receipt=dict(schema='fractal.root.scoped-acceptance.v1',id='ROOT-accepted-fixture',reviewer='Root fixture',decision='accepted',subject_ids=['E-checked'],
            scope='Exact fixed review consumer',usable_for=['named existing fixture consumer'],proof_pins=[dict(path='dev/sol/owned-proof.txt',sha256=truth.digest(proof.read_bytes()))],
            whole_phase_closed=False,closes=['DEBT-UI'],leaves_open=[],limits=['No model or whole-phase claim'],next_action='Use exact accepted result immediately')
        file=self.workspace/'dev/sol/acceptance.json';file.write_text(json.dumps(receipt),encoding='utf-8')
        sha=truth.digest(file.read_bytes())
        result=truth.accept_receipt(self.repo,'project.json','dev/sol/acceptance.json',sha)
        self.assertTrue(result['ok']);self.assertFalse(result['whole_phase_closed'])
        current=truth.read_json(self.repo/'project.json')
        self.assertEqual(current['debts'][0]['status'],'closed')
        self.assertTrue(self.run_truth()['ok'])
        self.assertTrue(truth.accept_receipt(self.repo,'project.json','dev/sol/acceptance.json',sha)['already_applied'])

    def test_stale_scoped_receipt_proof_refuses_before_any_source_or_view_write(self):
        self.run_truth(write=True)
        proof=self.workspace/'dev/sol/owned-proof.txt';proof.parent.mkdir(parents=True,exist_ok=True);proof.write_bytes(b'Changed proof\n')
        receipt=dict(schema='fractal.root.scoped-acceptance.v1',id='ROOT-stale-fixture',reviewer='Root fixture',decision='accepted',subject_ids=['E-checked'],
            scope='Exact fixed review',usable_for=['fixture'],proof_pins=[dict(path='dev/sol/owned-proof.txt',sha256='a'*64)],whole_phase_closed=False,
            closes=['DEBT-UI'],leaves_open=[],limits=[],next_action='No stale effect')
        file=self.workspace/'dev/sol/acceptance.json';file.write_text(json.dumps(receipt),encoding='utf-8')
        before={p:p.read_bytes() for p in self.workspace.rglob('*') if p.is_file()}
        with self.assertRaisesRegex(truth.TruthError,'stale acceptance proof'):
            truth.accept_receipt(self.repo,'project.json','dev/sol/acceptance.json',truth.digest(file.read_bytes()))
        self.assertEqual(before,{p:p.read_bytes() for p in before})

    def test_removing_semantic_baseline_cannot_bypass_accepted_property_guard(self):
        self.run_truth(write=True)
        manifest=self.repo/'project.outputs.json'
        old=json.loads(manifest.read_text(encoding='utf-8'))
        del old['semantic_hashes']
        manifest.write_text(json.dumps(old),encoding='utf-8')
        output=(self.repo/'PRODUCT.md').read_bytes()
        self.data['definitions'][0]['text']='# Removed rights\n'
        self.save()
        with self.assertRaisesRegex(truth.TruthError,'missing accepted semantic baseline'):
            self.run_truth(write=True)
        self.assertEqual(output,(self.repo/'PRODUCT.md').read_bytes())

    def test_later_view_conversion_requires_exact_preserved_input(self):
        self.run_truth(write=True)
        old = self.repo / 'tools-notes.md'
        raw = b'# Old tool notes\nOriginal sufficient evidence.\n'
        old.write_bytes(raw)
        archive = self.workspace / 'dev/sol/original-tool-notes'
        archive.parent.mkdir(parents=True,exist_ok=True)
        archive.write_bytes(raw)
        self.data['definitions'].append(dict(id='DEF-tools',path='repo/tools-notes.md',
            title='Tool notes',scope='dev',text='# Tool notes\nOne canonical record.\n'))
        view=dict(path='repo/tools-notes.md',renderer='definition',definition_id='DEF-tools')
        self.data['views'].append(view)
        self.save()
        with self.assertRaisesRegex(truth.TruthError,'refusing overwrite'):
            self.run_truth(write=True)
        view['adopt_from']=dict(path='dev/sol/original-tool-notes',sha256=truth.digest(raw))
        old.write_bytes(raw+b'Unreviewed later edit\n')
        self.save()
        with self.assertRaisesRegex(truth.TruthError,'refusing overwrite'):
            self.run_truth(write=True)
        old.write_bytes(raw)
        self.assertTrue(self.run_truth(write=True)['ok'])
        old.write_text('# Manual later status\n',encoding='utf-8')
        with self.assertRaisesRegex(truth.TruthError,'refusing overwrite'):
            self.run_truth(write=True)

    def test_accepted_property_loss_requires_causal_change_record(self):
        self.run_truth(write=True)
        before = truth.semantic_hashes(self.data)["C01.criterion"]
        self.data['requirements'][0]['criterion'] = 'Only a passing exit code is enough.'
        self.save()
        with self.assertRaisesRegex(truth.TruthError, 'accepted property changed without causal record'):
            self.run_truth(write=True)
        self.data['requirements'][0]['criterion'] = 'The expected consumer action occurs; refusal remains visible.'
        after = truth.semantic_hashes(self.data)["C01.criterion"]
        self.data['change_records'] = [{
            'field': 'C01.criterion', 'before_sha256': before, 'after_sha256': after,
            'reason': 'Explicit fixture-only revision, not permission inferred from rendering',
            'change': 'Revise criterion', 'dependencies': ['C01'],
            'affected_ids': ['C01','I-rights'], 'consumers':['repo/execution/src/host.rs'],
            'evidence_ids':['E-checked'],'source_refs':['S-plan'],
            'authority':dict(kind='existing_scope',actor='Root fixture owner',source_ref='S-plan'),
            'impact':'same_intent',
            'effect': 'Consumer must use the revised criterion',
            'verification': 'Independent semantic review still required'}]
        self.save()
        self.assertTrue(self.run_truth(write=True)['ok'])

    def test_composer_invariant_deletion_without_record_writes_nothing(self):
        invariant=self.data['invariants'][0]
        invariant['id']='I-COMPOSER3'
        invariant['text']='Provider, model and effort stay visible with real unsupported reasons.'
        for req in self.data['requirements']:
            req['invariant_ids']=['I-COMPOSER3']
        self.save()
        self.run_truth(write=True)
        before={p:p.read_bytes() for p in self.workspace.rglob('*') if p.is_file() and p.name!='project.json'}
        self.data['invariants']=[]
        for req in self.data['requirements']:
            req['invariant_ids']=[]
        self.save()
        with self.assertRaisesRegex(truth.TruthError,'accepted property changed without causal record: I-COMPOSER3'):
            self.run_truth(write=True)
        self.assertEqual(before,{p:p.read_bytes() for p in before})

    def test_substantive_change_needs_user_source_and_no_unknown_refs(self):
        self.run_truth(write=True)
        before=truth.semantic_hashes(self.data)['C01.criterion']
        self.data['requirements'][0]['criterion']='New mandatory property selected explicitly by fixture user.'
        after=truth.semantic_hashes(self.data)['C01.criterion']
        change=dict(field='C01.criterion',before_sha256=before,after_sha256=after,
            reason='Fixture user explicitly changed expected property',change='Replace mandatory criterion',
            dependencies=[],affected_ids=['C01'],consumers=['repo/execution'],effect='New expected consumer behavior',
            verification='Fixture evidence and independent review',evidence_ids=['E-checked'],source_refs=['S-plan'],
            authority=dict(kind='existing_scope',actor='Root fixture',source_ref='S-plan'),impact='mandatory_property')
        self.data['change_records']=[change]
        self.save()
        with self.assertRaisesRegex(truth.TruthError,'needs recorded user decision'):
            self.run_truth(write=True)
        change['authority']['kind']='user_decision'
        self.data['sources'][0]['kind']='recorded_user_decision'
        change['affected_ids']=['UNKNOWN-FUTURE']
        self.save()
        with self.assertRaisesRegex(truth.TruthError,'unknown reference'):
            self.run_truth(write=True)
        change['affected_ids']=['C01']
        self.save()
        self.assertTrue(self.run_truth(write=True)['ok'])

    def test_definition_and_phase_meaning_cannot_silently_disappear(self):
        self.run_truth(write=True)
        for table, key, value in [('definitions','text','# Lost rights\n'), ('phases','intent','Only compile.')]:
            original = self.data[table][0][key]
            self.data[table][0][key] = value
            self.save()
            with self.assertRaisesRegex(truth.TruthError, 'accepted property changed without causal record'):
                self.run_truth()
            self.data[table][0][key] = original

    def test_duplicate_current_table_and_invented_actual_consumer_are_refused(self):
        self.data['current']['requirements'] = copy.deepcopy(self.data['requirements'])
        self.rejected('duplicate current semantic table')
        del self.data['current']['requirements']
        self.data['requirements'][0]['realization'] = dict(status='bounded', producer='actual fixture producer',
            consumer='claimed connected consumer', evidence_ids=[], limits='No real consumer evidence')
        self.rejected('bounded actual consumer without evidence')

    def setUp(self):
        QA_ROOT.mkdir(parents=True, exist_ok=True)
        self.temp = tempfile.TemporaryDirectory(prefix="truth-", dir=QA_ROOT)
        self.workspace = Path(self.temp.name)
        self.repo = self.workspace / "repo"
        (self.repo / "tasks").mkdir(parents=True)
        (self.repo / "tasks/current.md").write_text("# Authorized fixture task\n", encoding="utf-8")
        self.data = fixture()
        self.save()

    def tearDown(self):
        # TemporaryDirectory is restricted to the checked, newly created own
        # fixture root; no real project outputs are passed to this cleanup.
        self.temp.cleanup()

    def save(self):
        (self.repo / "project.json").write_text(json.dumps(self.data, ensure_ascii=False, indent=2), encoding="utf-8")

    def run_truth(self, **kwargs):
        return truth.run(self.repo, **kwargs)

    def rejected(self, phrase):
        self.save()
        with self.assertRaisesRegex(truth.TruthError, phrase):
            self.run_truth(write=True)
        self.assertFalse((self.repo / "project.outputs.json").exists())

    def test_deterministic_render_all_views_and_readonly_check(self):
        result = self.run_truth(write=True)
        self.assertEqual(len(result["changed"]), len(self.data["views"]))
        paths = [self.workspace / x["path"] for x in self.data["views"]] + [self.repo / "project.outputs.json", self.repo / "project.json"]
        before = {p: (p.read_bytes(), p.stat().st_mtime_ns) for p in paths}
        self.assertTrue(self.run_truth()["ok"])
        self.assertEqual(self.run_truth(write=True)["changed"], [])
        self.assertEqual(before, {p: (p.read_bytes(), p.stat().st_mtime_ns) for p in paths})
        for view in self.data["views"]:
            self.assertNotIn(b"\r", (self.workspace / view["path"]).read_bytes())
        self.assertIn("| Активное поручение | [Текущее поручение](tasks/current.md) |", (self.repo / "NEXT.md").read_text(encoding="utf-8"))
        self.assertIn("[Каноническая запись](../../repo/project.json)", (self.workspace / "dev/sol/STATE.md").read_text(encoding="utf-8"))
        self.assertNotIn("STALE-OLD-STATUS", (self.repo / "DEPENDENCIES.md").read_text(encoding="utf-8"))
        coverage = json.loads((self.workspace / "dev/sol/coverage.json").read_text(encoding="utf-8"))
        self.assertEqual(coverage["requirements"], self.data["requirements"])

    def test_legitimate_source_update_preserves_unaffected_definition(self):
        self.run_truth(write=True)
        definition = self.repo / "PRODUCT.md"
        initial = (definition.read_bytes(), definition.stat().st_mtime_ns)
        self.data["current"]["summary"] = "Accepted another bounded candidate, remaining work explicit."
        self.save()
        result = self.run_truth()
        self.assertFalse(result["ok"])
        self.assertEqual(result["manual_views"], [])
        result = self.run_truth(write=True)
        self.assertIn("repo/NEXT.md", result["changed"])
        self.assertIn("dev/sol/STATE.md", result["changed"])
        self.assertNotIn("repo/PRODUCT.md", result["changed"])
        self.assertEqual(initial, (definition.read_bytes(), definition.stat().st_mtime_ns))
        self.assertTrue(self.run_truth()["ok"])

    def test_tamper_refused_even_with_legitimate_source_edit(self):
        self.run_truth(write=True)
        target = self.repo / "NEXT.md"
        target.write_text("# Manually claimed completion\n", encoding="utf-8")
        self.data["current"]["summary"] = "A legitimate new canonical fact."
        self.save()
        before = target.read_bytes()
        self.assertIn("repo/NEXT.md", self.run_truth()["manual_views"])
        with self.assertRaisesRegex(truth.TruthError, "refusing overwrite"):
            self.run_truth(write=True)
        self.assertEqual(before, target.read_bytes())
        with self.assertRaisesRegex(truth.TruthError, "first conversion"):
            self.run_truth(write=True, adopt=True)

    def test_initial_adoption_is_explicit_and_check_never_writes(self):
        old = self.repo / "PRODUCT.md"
        old.write_text("# Existing original paper\n", encoding="utf-8")
        self.assertFalse(self.run_truth()["ok"])
        self.assertEqual(list(self.repo.glob("*.json")), [self.repo / "project.json"])
        with self.assertRaisesRegex(truth.TruthError, "refusing overwrite"):
            self.run_truth(write=True)
        self.run_truth(write=True, adopt=True)
        self.assertIn("Preserve meaning", old.read_text(encoding="utf-8"))

    def test_lost_canonical_id(self):
        self.data["requirements"].pop()
        self.rejected("lost canonical requirement")

    def test_unknown_reference_and_duplicate_id(self):
        self.data["requirements"][0]["source_refs"] = ["UNKNOWN"]
        self.rejected("unknown reference")
        self.data = fixture()
        self.data["requirements"].append(copy.deepcopy(self.data["requirements"][0]))
        self.rejected("duplicate id")

    def test_source_fragments_are_allowed_but_typed_ids_are_exact(self):
        self.data["requirements"][0]["source_refs"] = ["S-plan#P001"]
        self.save()
        self.assertTrue(self.run_truth(write=True)["ok"])
        self.data["requirements"][0]["evidence_ids"] = ["E-checked#invented"]
        self.save()
        with self.assertRaisesRegex(truth.TruthError, "unknown reference"):
            self.run_truth()

    def test_status_overclaim_with_residual_or_missing_negative(self):
        req = self.data["requirements"][0]
        req.update(state="satisfied", accepted_scope=["Declared scoped outcome"], evidence_ids=["E-checked"])
        self.rejected("blanket completion")
        req["remaining_scope"] = []
        self.data["evidence"][0]["checks"] = ["positive"]
        self.rejected("positive/negative")
        self.data["evidence"][0]["checks"].append("negative")
        self.save()
        self.assertTrue(self.run_truth(write=True)["ok"])

    def test_accepted_scope_requires_evidence_and_partial_has_residual(self):
        req = self.data["requirements"][0]
        req["accepted_scope"] = ["Bounded accepted part"]
        self.rejected("accepted scope without evidence")
        req.update(evidence_ids=["E-checked"], state="partial", debt_ids=[])
        self.rejected("partial requires")

    def test_hypothesis_cannot_be_promoted_to_satisfied(self):
        req = next(x for x in self.data["requirements"] if x["id"] == "H01")
        req.update(state="satisfied", accepted_scope=["Mechanism named in a source"], remaining_scope=[], evidence_ids=["E-checked"])
        self.rejected("hypothesis cannot")

    def test_dependency_cycles_and_invariant_unknown_refs(self):
        self.data["requirements"][0]["depends_on"] = ["C02"]
        self.data["requirements"][1]["depends_on"] = ["C01"]
        self.rejected("dependency cycle")
        self.data = fixture()
        self.data["invariants"][0]["requirement_ids"] = ["C99"]
        self.rejected("unknown reference")
        self.data = fixture()
        self.data["invariants"][0]["source_refs"] = ["UNKNOWN-SOURCE"]
        self.rejected("unknown reference")

    def test_missing_real_criterion_or_active_task(self):
        self.data["requirements"][0]["consumer"] = ""
        self.rejected("criterion/producer/consumer")
        self.data = fixture()
        self.data["current"]["active_task"] = "repo/tasks/missing.md"
        self.rejected("active task missing")

    def test_escape_protected_collision_and_reserved_path(self):
        for value in ("repo/../outside.md", "repo/.codex/unsafe.md", "repo/.git/unsafe.md",
                      "repo/profiles/unsafe.md", "repo/credentials/unsafe.md", "repo/private/unsafe.md",
                      "dev/other/no.md", "C:/unsafe.md", "repo/NUL.md"):
            with self.subTest(path=value):
                self.data = fixture()
                self.data["views"].append({"path": value, "renderer": "overview"})
                self.rejected("path|protected|reserved")
        for value in ("repo/PROJECT.md", "repo/project.json", "repo/PROJECT.md/child.md", "repo/tools/project_truth.py", truth.MANIFEST):
            with self.subTest(path=value):
                self.data = fixture()
                self.data["views"].append({"path": value, "renderer": "overview"})
                self.rejected("colli")

    def test_hardlinked_output_and_data_are_refused_before_mutation(self):
        external = self.workspace / "outside.txt"
        external.write_text("Keep exact bytes", encoding="utf-8")
        os.link(external, self.repo / "PROJECT.md")
        self.rejected("hardlinked")
        self.assertEqual(external.read_text(encoding="utf-8"), "Keep exact bytes")
        (self.repo / "PROJECT.md").unlink()
        os.link(self.repo / "project.json", self.repo / "duplicate.json")
        with self.assertRaisesRegex(truth.TruthError, "hardlinked"):
            self.run_truth()

    def test_symlink_or_windows_junction_is_refused(self):
        outside = self.workspace / "outside"
        outside.mkdir()
        link = self.repo / "linked"
        try:
            link.symlink_to(outside, target_is_directory=True)
        except OSError:
            if os.name != "nt":
                raise
            result = subprocess.run(["cmd", "/c", "mklink", "/J", str(link), str(outside)], capture_output=True)
            if result.returncode:
                self.skipTest("No symlink/junction creation available for owned fixture")
        self.data["views"].append({"path": "repo/linked/unsafe.md", "renderer": "overview"})
        self.rejected("reparse/symlink")
        self.assertEqual(list(outside.iterdir()), [])
        # Remove only the exact link created above, never recursively traverse it.
        if link.is_symlink():
            link.unlink()
        else:
            link.rmdir()

    def test_unknown_renderer_and_lost_phase(self):
        self.data["views"][1]["renderer"] = "execute_script"
        self.rejected("unknown renderer")
        self.data = fixture()
        self.data["phases"].pop()
        self.rejected("lost canonical phase")

    def test_definition_invariants_are_rendered_from_one_record(self):
        self.data["definitions"][0]["invariant_ids"] = ["I-rights"]
        self.data["current"]["protected"] = ["I-rights"]
        self.save()
        self.run_truth(write=True)
        text = self.data["invariants"][0]["text"]
        self.assertIn(text, (self.repo / "PRODUCT.md").read_text(encoding="utf-8"))
        self.assertIn(text, (self.repo / "NEXT.md").read_text(encoding="utf-8"))
        self.data["definitions"][0]["invariant_ids"] = ["I-unknown"]
        self.save()
        with self.assertRaisesRegex(truth.TruthError, "unknown reference"):
            self.run_truth()

    def test_code_config_and_noncoverage_json_cannot_be_outputs(self):
        for path, renderer in (("repo/execution/src/main.rs", "overview"),
                                ("repo/Cargo.toml", "definition"),
                                ("repo/design/coverage.json", "coverage_json"),
                                ("dev/sol/manifest.json", "coverage_json"),
                                ("dev/sol/coverage.json", "overview")):
            with self.subTest(path=path, renderer=renderer):
                self.data = fixture()
                self.data["views"].append({"path": path, "renderer": renderer, "definition_id": "DEF-product"})
                self.save()
                with self.assertRaisesRegex(truth.TruthError, "document|coverage projection|collision"):
                    self.run_truth(write=True)
                self.assertFalse((self.repo / "project.outputs.json").exists())

    def test_interrupted_publication_resumes_only_exact_generated_progress(self):
        real_write = truth.write_bytes
        def interrupt_after_one():
            count = 0
            def interrupted(path, content):
                nonlocal count
                count += 1
                if count == 2:
                    raise OSError("controlled fixture write failure")
                return real_write(path, content)
            return interrupted
        with mock.patch.object(truth, "write_bytes", side_effect=interrupt_after_one()):
            with self.assertRaisesRegex(OSError, "controlled fixture"):
                self.run_truth(write=True)
        self.assertFalse((self.repo / "project.outputs.json").exists())
        self.assertTrue(self.run_truth(write=True)["ok"])
        old_manifest = (self.repo / "project.outputs.json").read_bytes()
        self.data["current"]["summary"] = "An intended source change after first publication."
        self.save()
        with mock.patch.object(truth, "write_bytes", side_effect=interrupt_after_one()):
            with self.assertRaisesRegex(OSError, "controlled fixture"):
                self.run_truth(write=True)
        self.assertEqual(old_manifest, (self.repo / "project.outputs.json").read_bytes())
        self.assertEqual(self.run_truth()["manual_views"], [])
        self.assertTrue(self.run_truth(write=True)["ok"])
        self.assertTrue(self.run_truth()["ok"])

    def test_missing_generated_file_is_tamper_and_cli_default_readonly(self):
        self.run_truth(write=True)
        (self.repo / "NEXT.md").unlink()
        before = (self.repo / "project.outputs.json").read_bytes()
        result = subprocess.run([sys.executable, "-X", "utf8", str(TOOL), "--repo", str(self.repo)], capture_output=True, text=True, encoding="utf-8")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("repo/NEXT.md", json.loads(result.stdout)["manual_views"])
        self.assertFalse((self.repo / "NEXT.md").exists())
        self.assertEqual(before, (self.repo / "project.outputs.json").read_bytes())


if __name__ == "__main__":
    unittest.main()
