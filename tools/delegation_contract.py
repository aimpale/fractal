"""A cooperating development consumer gate, reusing handoff's byte verifier.

This is not a launcher, sandbox, dispatcher, signature or semantic LLM proof.
An independently pinned issuer record supplies the current goal and limits;
a capsule cannot grant itself authority. All input/effect paths are exact files.
Native launches are refused: this tool has no verified native enforcement path.
Receipts distinguish assigned, delivered, received, started and completed. A
started attempt without completion is unknown and must never be auto-replayed.

Same-user editors can forge these unsigned records. Callbacks are trusted local
implementation, not untrusted models; declared paths do not confine a callback.
"""
from __future__ import annotations

import argparse
import copy
import importlib.util
import json
from pathlib import Path
import re
import sys
from typing import Any, Callable

# Exact-file import avoids Python's directory-discovery read requirement in a
# split filesystem sandbox. It does not grant the whole tools directory.
_handoff_path = Path(__file__).with_name("handoff.py")
handoff = sys.modules.get("handoff")
if handoff is None or Path(getattr(handoff, "__file__", "")) != _handoff_path:
    _handoff_spec = importlib.util.spec_from_file_location("handoff", _handoff_path)
    handoff = importlib.util.module_from_spec(_handoff_spec)
    sys.modules["handoff"] = handoff
    _handoff_spec.loader.exec_module(handoff)

AUTHORITY = "fractal.dev.delegation.authority.v1"
CONTRACT = "fractal.dev.delegation.contract.v1"
RECEIPT = "fractal.dev.delegation.receipt.v1"
ACCEPTANCE = "fractal.dev.delegation.acceptance.v1"
LIMIT = 2 * 1024 * 1024
PROTECTED = handoff.PROTECTED_COMPONENTS | {
    "history", "profiles", "profile", "userdata", "live-data", "live_data",
    "fractal-p1p2-data-20261114",
}
ACTIONS = {"read-review", "owned-development", "native-launch"}
IMPLEMENTATION_SHA256 = handoff._sha256(handoff.read_regular_bytes(str(Path(__file__).absolute()), LIMIT))


class Refused(ValueError):
    pass


def need(condition: Any, cause: str) -> None:
    if not condition:
        raise Refused(cause)


def sha(data: bytes) -> str:
    return handoff._sha256(data)


def encoded(value: Any) -> bytes:
    return handoff._canonical(value)


def object_keys(value: Any, required: str, optional: str = "") -> None:
    need(isinstance(value, dict) and set(required.split()) <= set(value)
         and set(value) <= set((required + ' ' + optional).split()), "invalid_fields")


def text(value: Any) -> None:
    need(isinstance(value, str) and 0 < len(value) <= 4096 and value.strip() == value
         and not any(ord(c) < 32 for c in value), "invalid_text")


def texts(value: Any, *, empty: bool = False) -> None:
    need(isinstance(value, list) and len(value) <= 128 and (empty or value), "invalid_list")
    for item in value:
        text(item)
    need(len(value) == len(set(value)), "duplicate_list_value")


def hex64(value: Any) -> None:
    need(isinstance(value, str) and re.fullmatch(r"[0-9a-f]{64}", value), "invalid_digest")


def relative(value: Any) -> str:
    parts = handoff._relative_parts(value, handoff.Violation)
    need(not any(p.casefold() in PROTECTED for p in parts), "protected_path")
    return "/".join(parts)


def paths(value: Any, *, empty: bool = False) -> None:
    texts(value, empty=empty)
    for item in value:
        relative(item)
    need(len({p.casefold() for p in value}) == len(value), "ambiguous_path")


def load_control(root: str, rel: str) -> tuple[dict[str, Any], str]:
    rel = relative(rel)
    raw = handoff._read_live_source(root, rel, LIMIT)
    return handoff._load_json(raw, "delegation record"), sha(raw)


def save_new(root: str, rel: str, value: Any) -> None:
    rel = relative(rel)
    target = handoff._absolute_contained(root, rel.split("/"), handoff.Violation)
    handoff._write_new_file(target, handoff._json_pretty(value))


def source_ids(source: dict[str, Any], name: str) -> set[str]:
    items = source.get(name)
    need(isinstance(items, list) and all(isinstance(i, dict) and isinstance(i.get("id"), str)
                                      for i in items), "invalid_canonical_records")
    result = {i["id"] for i in items}
    need(len(result) == len(items), "duplicate_canonical_id")
    return result


def validate_authority(authority: dict[str, Any]) -> None:
    object_keys(authority, "schema id revision state canonical goal requirement_ids invariant_ids constraints read_paths effect_paths actions expected_result receipt_dir", "purpose verification_paths delivery_id")
    need(authority["schema"] == AUTHORITY, "wrong_authority_schema")
    text(authority["id"])
    need(type(authority["revision"]) is int and authority["revision"] > 0, "invalid_revision")
    need(authority["state"] == "active", "inactive_authority")
    object_keys(authority["canonical"], "path sha256")
    relative(authority["canonical"]["path"])
    hex64(authority["canonical"]["sha256"])
    object_keys(authority["goal"], "id text")
    text(authority["goal"]["id"])
    text(authority["goal"]["text"])
    for name in ("requirement_ids", "invariant_ids", "constraints", "actions"):
        texts(authority[name])
    need(set(authority["actions"]) <= ACTIONS, "unsupported_action")
    if 'purpose' in authority:
        need(authority['purpose'] in {'repair','review','verify','dependent-assignment','delivery'}, 'unsupported_issuer_purpose')
    if 'delivery_id' in authority:
        text(authority['delivery_id']);need(authority.get('purpose')=='delivery','delivery_target_requires_delivery_purpose')
    paths(authority["read_paths"])
    paths(authority["effect_paths"], empty=True)
    paths(authority.get('verification_paths',[]),empty=True)
    need(not set(authority.get('verification_paths',[])) & set(authority['read_paths']),'verification_input_overlap')
    need(authority["canonical"]["path"] in authority["read_paths"], "canonical_not_readable")
    text(authority["expected_result"])
    relative(authority["receipt_dir"])
    for value in authority["read_paths"] + authority["effect_paths"] + authority.get('verification_paths',[]):
        need(value != authority["receipt_dir"] and not value.casefold().startswith(
             authority["receipt_dir"].casefold() + "/"), "receipt_scope_overlap")


def validate_contract(contract: dict[str, Any], authority: dict[str, Any], authority_sha: str,
                      parent: dict[str, Any] | None = None) -> None:
    object_keys(contract, "schema id consumer authority_sha256 canonical goal requirement_ids invariant_ids constraints read_paths effect_paths actions expected_result parent_sha256 delivery", "purpose verification_paths delivery_id")
    need(contract["schema"] == CONTRACT, "wrong_contract_schema")
    text(contract["id"])
    handoff._consumer_id(contract["consumer"], error_cls=handoff.Violation)
    hex64(contract["authority_sha256"])
    need(contract["authority_sha256"] == authority_sha, "stale_authority")
    need(contract["canonical"] == authority["canonical"], "alternate_canonical_source")
    need(contract["goal"] == authority["goal"], "goal_conflict")
    need(contract.get('purpose') == authority.get('purpose'), 'issuer_purpose_conflict')
    need(contract.get('delivery_id')==authority.get('delivery_id'),'issuer_delivery_target_conflict')
    need(contract["invariant_ids"] == authority["invariant_ids"] and
         contract["constraints"] == authority["constraints"], "lost_mandatory_constraint")
    need(contract["expected_result"] == authority["expected_result"], "result_conflict")
    for key in ("requirement_ids", "actions"):
        texts(contract[key])
    for key in ("read_paths", "effect_paths"):
        paths(contract[key], empty=key == "effect_paths")
    paths(contract.get('verification_paths',[]),empty=True)
    need(not set(contract.get('verification_paths',[])) & set(contract['read_paths']),'verification_input_overlap')
    limit = parent or authority
    for key in ("requirement_ids", "read_paths", "effect_paths", "actions"):
        need(set(contract[key]) <= set(limit[key]), "scope_expansion_" + key)
    need(set(contract.get('verification_paths',[])) <= set(limit.get('verification_paths',[])),'scope_expansion_verification_paths')
    need(authority["canonical"]["path"] in contract["read_paths"], "canonical_not_readable")
    if parent is None:
        need(contract["parent_sha256"] is None, "missing_parent")
    else:
        need(contract["parent_sha256"] == sha(encoded(parent)), "wrong_parent")
        need(contract["consumer"] != parent["consumer"], "nested_consumer_conflict")
    object_keys(contract["delivery"], "state consumer notice_id")
    delivery = contract["delivery"]
    need(delivery["state"] == "delivered", "assignment_not_delivered")
    need(delivery["consumer"] == contract["consumer"], "wrong_delivery_consumer")
    text(delivery["notice_id"])


class ConsumerGate:
    """A gate called by the actual cooperating implementation before its work.

    The external caller pins both control records. Transport notice is issuer
    declaration; invocation of this consumer is the observed receipt. Neither
    notice nor callback completion proves model understanding or user acceptance.
    """
    def __init__(self, *, root: str, authority: str, authority_sha256: str,
                 contract: str, contract_sha256: str, consumer: str,
                 packet: str, parents: list[str] | None = None):
        self.root = handoff._validate_root(root)
        self.authority_path = relative(authority)
        self.contract_path = relative(contract)
        self.packet_path = relative(packet)
        hex64(authority_sha256)
        hex64(contract_sha256)
        self.authority_sha = authority_sha256
        self.contract_sha = contract_sha256
        self.consumer = consumer
        self.parents = parents or []
        need(len(self.parents) <= 8, "lineage_too_deep")
        self.validate()

    def validate(self) -> dict[str, Any]:
        authority, actual = load_control(self.root, self.authority_path)
        need(actual == self.authority_sha, "stale_authority")
        validate_authority(authority)
        contract, actual = load_control(self.root, self.contract_path)
        need(actual == self.contract_sha, "stale_contract")
        parent = None
        for rel in self.parents:
            item, _ = load_control(self.root, rel)
            validate_contract(item, authority, self.authority_sha, parent)
            parent = item
        validate_contract(contract, authority, self.authority_sha, parent)
        need(contract["consumer"] == self.consumer, "wrong_consumer")
        # Reject an alternate/extra input BEFORE handoff opens any source.
        packet, _ = load_control(self.root, self.packet_path)
        need(isinstance(packet.get("sources"), list) and packet["sources"], "missing_sources")
        actual_paths = []
        for item in packet["sources"]:
            need(isinstance(item, dict), "invalid_packet_source")
            relative(item.get("path"))
            need(item.get("mode") == "live", "noncurrent_input")
            actual_paths.append(item["path"])
        need(len(actual_paths) == len(set(actual_paths)), "duplicate_packet_source")
        canonical_path = authority["canonical"]["path"]
        # The canonical JSON may exceed handoff's 256 KiB/source bound. It is
        # independently read, pinned and parsed here; packet contains the other
        # exact inputs. No handoff limit is raised to accommodate this gate.
        need(set(actual_paths) == set(contract["read_paths"]) - {canonical_path}, "input_scope_conflict")
        raw = handoff._read_live_source(self.root, canonical_path, LIMIT)
        need(sha(raw) == authority["canonical"]["sha256"], "stale_canonical_source")
        source = handoff._load_json(raw, "canonical source")
        need(source.get("schema") == "fractal.project.truth.v1", "unknown_canonical_schema")
        need(set(contract["requirement_ids"]) <= source_ids(source, "requirements"), "unknown_requirement")
        need(set(contract["invariant_ids"]) <= source_ids(source, "invariants"), "unknown_invariant")
        verified = handoff._verify(self.root, packet, self.consumer)
        self.authority = authority
        self.contract = contract
        self.verified = verified
        self.source = source
        self.prefix = authority["receipt_dir"] + "/" + self.contract_sha
        return verified

    def _receipt(self, stage: str, **extra: Any) -> dict[str, Any]:
        return {"schema": RECEIPT, "stage": stage, "authority_sha256": self.authority_sha,
                "contract_sha256": self.contract_sha, "consumer": self.consumer,
                "implementation_sha256": IMPLEMENTATION_SHA256,
                "canonical": self.authority["canonical"], "goal": self.authority["goal"],
                "requirement_ids": self.contract["requirement_ids"],
                "snapshot_sha256": self.verified["snapshot_sha256"],
                "packet_digest": self.verified["packet"]["packet_digest"], **extra}

    def _exists(self, stage: str) -> bool:
        path = handoff._absolute_contained(self.root, (self.prefix + "." + stage + ".json").split("/"), handoff.Violation)
        handoff._check_chain_abs(str(Path(path).parent), handoff.Violation, "receipt directory")
        if Path(path).exists():
            handoff._check_chain_abs(path, handoff.Violation, "receipt")
        return Path(path).exists()

    def run(self, action: str, consume: Callable[[dict[str, Any]], dict[str, Any]]) -> dict[str, Any]:
        need(action in self.contract["actions"], "action_outside_scope")
        need(action != "native-launch", "native_input_effect_boundary_unverified")
        if action == 'owned-development':
            # Purpose is the separately pinned issuer field, never callback or
            # model input. Repair/review/verify can fix an unclosed prerequisite;
            # new dependent work/delivery must pass the same canonical gate.
            purpose = self.authority.get('purpose')
            need(purpose is not None, 'missing_issuer_purpose')
            engine_path = Path(__file__).with_name('project_truth.py')
            engine_spec = importlib.util.spec_from_file_location('_delegation_stage_admission', engine_path)
            engine = importlib.util.module_from_spec(engine_spec)
            engine_spec.loader.exec_module(engine)
            def read_stage_proof(ref):
                need(ref in self.contract['read_paths'] + self.contract.get('verification_paths',[]), 'proof_not_in_issuer_read_scope: '+ref)
                if ref in self.contract['read_paths']:
                    return handoff._read_live_source(self.root,ref,LIMIT)
                return engine.proof_bytes(engine.Layout(Path(self.root)/'repo'),ref)
            def check_production():
                layout=engine.Layout(Path(self.root)/'repo')
                def fingerprint(ref,kind):
                    need(ref in self.contract['read_paths'] + self.contract.get('verification_paths',[]),'production_file_not_in_issuer_read_scope: '+ref)
                    return engine.footprint_digest(layout,ref,kind,self.source)
                return engine.production_status(self.source,read_stage_proof,fingerprint)
            admitted = engine.admission(self.source, purpose, proof_reader=read_stage_proof,production_check=check_production,delivery_id=self.authority.get('delivery_id'))
            need(admitted['allowed'], 'unclosed_phase_prerequisite: ' + '; '.join(admitted.get('reasons', [])))
        need(not self._exists("started"), "attempt_already_started_reconcile_before_repeat")
        self.validate()
        if not self._exists("received"):
            save_new(self.root, self.prefix + ".received.json", self._receipt(
                "received", delivery=self.contract["delivery"],
                meaning="Implemented consumer loaded and validated these exact inputs; no understanding claim."))
        # Persist BEFORE callback: a crash or missing completion remains unknown.
        save_new(self.root, self.prefix + ".started.json", self._receipt("started", action=action))
        self.validate()
        payload = {"snapshot": self.verified["snapshot_text"], "source": copy.deepcopy(self.source),
                   "contract": copy.deepcopy(self.contract),
                   "inputs": [{"path": s["path"], "sha256": s["source_sha256"]}
                              for s in self.verified["sources"]]}
        result = consume(payload)
        need(isinstance(result, dict) and {"result", "evidence"} <= set(result)
             and set(result) <= {"result", "evidence", "consumed_obligations"}, "invalid_result_fields")
        text(result["result"])
        need(isinstance(result["evidence"], list) and result["evidence"], "missing_evidence")
        allowed = set(self.contract["read_paths"] + self.contract["effect_paths"])
        for item in result["evidence"]:
            object_keys(item, "path sha256")
            need(relative(item["path"]) in allowed, "evidence_outside_scope")
            hex64(item["sha256"])
            raw = handoff._read_live_source(self.root, item["path"], LIMIT)
            need(sha(raw) == item["sha256"], "evidence_mismatch")
        # Inputs changing during the action leave an unknown attempt, not success.
        self.validate()
        completion = self._receipt("completed", action=action, result=result,
                                  acceptance="not-accepted; independent review required")
        save_new(self.root, self.prefix + ".completed.json", completion)
        return completion

    def accept(self, *, reviewer: str, completion_sha256: str,
               evidence: list[dict[str, str]], verdict: str) -> dict[str, Any]:
        """Record an explicit reviewer verdict on exactly pinned produced evidence."""
        self.validate()
        text(reviewer)
        need(reviewer != self.consumer, "independent_reviewer_required")
        need(verdict in {"accepted", "rejected"}, "invalid_verdict")
        hex64(completion_sha256)
        completion, actual = load_control(self.root, self.prefix + ".completed.json")
        need(actual == completion_sha256 and completion.get("stage") == "completed"
             and completion.get("contract_sha256") == self.contract_sha, "wrong_completion")
        need(evidence == completion["result"]["evidence"], "acceptance_evidence_conflict")
        for item in evidence:
            raw = handoff._read_live_source(self.root, relative(item["path"]), LIMIT)
            need(sha(raw) == item["sha256"], "stale_acceptance_evidence")
        result = {"schema": ACCEPTANCE, "contract_sha256": self.contract_sha,
                  "completion_sha256": actual, "reviewer": reviewer, "verdict": verdict,
                  "goal": self.authority["goal"], "evidence": evidence,
                  "meaning": "Recorded explicit same-user reviewer verdict; no user/product acceptance implied."}
        save_new(self.root, self.prefix + ".acceptance.json", result)
        return result


def review_inputs(payload: dict[str, Any]) -> dict[str, Any]:
    """Actual deterministic consumer: select obligations from the parsed source.

    No source text is executed or interpreted as a command. The returned receipt
    proves this implementation consumed the source, not that an LLM obeyed it.
    """
    source, contract = payload["source"], payload["contract"]
    selected = [r for r in source["requirements"] if r["id"] in contract["requirement_ids"]]
    invariants = [r for r in source["invariants"] if r["id"] in contract["invariant_ids"]]
    need(all(isinstance(r.get("criterion"), str) and r["criterion"].strip() for r in selected)
         and all(isinstance(r.get("text"), str) and r["text"].strip() for r in invariants), "missing_obligation_text")
    projection = {"requirements": [{"id": r["id"], "criterion": r["criterion"]} for r in selected],
                  "invariants": [{"id": r["id"], "text": r["text"]} for r in invariants],
                  "snapshot_sha256": sha(payload["snapshot"].encode("utf-8"))}
    return {"result": "Obligations consumed for review; projection SHA256 " + sha(encoded(projection)),
            "consumed_obligations": projection,
            "evidence": [{"path": contract["canonical"]["path"], "sha256": contract["canonical"]["sha256"]},
                         *payload["inputs"]]}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", required=True)
    parser.add_argument("--authority", required=True)
    parser.add_argument("--authority-sha256", required=True)
    parser.add_argument("--contract", required=True)
    parser.add_argument("--contract-sha256", required=True)
    parser.add_argument("--consumer", required=True)
    parser.add_argument("--packet", required=True)
    parser.add_argument("--parent", action="append", default=[])
    args = parser.parse_args(argv)
    try:
        gate = ConsumerGate(root=args.root, authority=args.authority,
                            authority_sha256=args.authority_sha256, contract=args.contract,
                            contract_sha256=args.contract_sha256, consumer=args.consumer,
                            packet=args.packet, parents=args.parent)
        result = gate.run("read-review", review_inputs)
        print(json.dumps(result, ensure_ascii=False, sort_keys=True))
        return 0
    except (Refused, handoff.HandoffError) as exc:
        cause = exc.cause if isinstance(exc, handoff.HandoffError) else str(exc)
        print(json.dumps({"status": "refused", "cause": cause, "automatic_retry": False}), file=sys.stderr)
        return 2
    except Exception as exc:
        print(json.dumps({"status": "unknown", "error_type": type(exc).__name__, "automatic_retry": False}), file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    raise SystemExit(main())
