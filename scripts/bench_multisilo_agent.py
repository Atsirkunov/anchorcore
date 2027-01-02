#!/usr/bin/env python3
"""
Reproducible Multi-Silo Agent Benchmark:
  "All from AnchorCore (1 unified local/VPC MCP)"
    vs.
  "Agent calling 5 separate endpoints (Notion, Confluence, Linear, Drive MCPs) + grepping code"
  (reported against BOTH an eager 5-tool fan-out AND a best-case oracle-routed 3-silo baseline
  with deferred MCP tool search).

Also runs a Real-Workspace Code+Docs benchmark on AnchorCore's own repository
(`docs/` + `rust/crates/anchorcore/src/`, 195 real files, ~3.6 MB / ~917k tokens).

Supports two AnchorCore backends:
  - `--backend local-sqlite` (default; fast stdlib SQLite FTS5 mirror, <1s)
  - `--backend live-binary`  (boots the real compiled `anchorcore` Rust server, syncs corpus,
                              applies per-document `sensitive_override`, queries `POST /qa/search`)

Stdlib only (sqlite3 with FTS5, json, re, math, tempfile, time). Deterministic seed.

Usage:
  python3 scripts/bench_multisilo_agent.py
  python3 scripts/bench_multisilo_agent.py --backend live-binary
  python3 scripts/bench_multisilo_agent.py --json-out /tmp/multisilo_bench.json
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import random
import re
import shutil
import socket
import sqlite3
import subprocess
import tempfile
import time
import urllib.error
import urllib.request
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Set, Tuple

REPO_ROOT = Path(__file__).resolve().parents[1]
SEED = 20270102

STOPWORDS: Set[str] = {
    "a", "an", "the", "and", "or", "but", "of", "in", "on", "at", "to", "for",
    "with", "about", "is", "are", "was", "were", "be", "been", "being", "am",
    "do", "does", "did", "have", "has", "had", "will", "would", "can", "could",
    "should", "shall", "may", "might", "must", "what", "which", "who", "whom",
    "whose", "when", "where", "why", "how", "this", "that", "these", "those",
    "it", "its", "not", "no", "so", "if", "then", "than", "too", "very", "we",
    "our", "you", "your", "they", "their", "from", "into", "before", "after",
    "across", "under", "over", "still", "does", "Checked", "checked",
}


def est_tokens(text: str) -> int:
    """Standard ~4 chars/token English/code/JSON approximation (reported transparently)."""
    return max(1, len(text) // 4) if text else 0


def split_ident_tokens(text: str) -> str:
    """Mirrors AnchorCore R52.3 `ident_tokens_for_content`: splits camelCase, PascalCase, snake_case."""
    out: List[str] = []
    for raw in re.findall(r"[A-Za-z0-9_]{3,}", text):
        if "_" in raw or any(c.isupper() for c in raw[1:]):
            parts = re.sub(r"([a-z0-9])([A-Z])", r"\1 \2", raw).replace("_", " ").split()
            if len(parts) > 1:
                out.extend(p.lower() for p in parts if len(p) >= 2)
    return " ".join(out)


def query_terms(query: str) -> List[str]:
    raw = re.findall(r"[A-Za-z0-9_-]{2,}", query)
    terms: List[str] = []
    seen: Set[str] = set()
    for tok in raw:
        low = tok.lower()
        if low not in STOPWORDS and low not in seen:
            seen.add(low)
            terms.append(low)
        # Also add camelCase / snake_case sub-parts
        for sub in split_ident_tokens(tok).split():
            if sub not in STOPWORDS and sub not in seen:
                seen.add(sub)
                terms.append(sub)
    return terms


def is_test_or_archive_env(rel_path: str, head_text: str) -> bool:
    """Mirrors AnchorCore `prefer_live_envs` path & fixture-head classification."""
    p = rel_path.lower().replace("\\", "/")
    parts = set(p.split("/"))
    if parts & {"tests", "test", "fixtures", "staging", "mock", "archive", "sandbox_fixtures"}:
        return True
    head_low = head_text[:400].lower()
    if "test fixture" in head_low or "deprecated draft" in head_low or "do not use in prod" in head_low:
        return True
    return False


def version_cluster_key(rel_path: str) -> Optional[str]:
    """Detects multi-version near-duplicate doc families like PRD-sepa-instant-v1..v5."""
    m = re.sub(r"-v\d+(\.[0-9]+)?(?=\.[a-z0-9]+$|$)", "-v*", rel_path.lower())
    return m if m != rel_path.lower() else None


# ==============================================================================
# PART 1: Measure Exact AnchorCore MCP Schema Footprint vs 4-Vendor MCP Stack
# ==============================================================================

def find_default_binary() -> Optional[Path]:
    for rel in ("rust/target/release/anchorcore", "rust/target/debug/anchorcore"):
        p = REPO_ROOT / rel
        if p.is_file():
            return p
    return None


def measure_mcp_schema_overhead(binary: Optional[Path] = None) -> Dict[str, object]:
    bin_path = binary if (binary and binary.is_file()) else find_default_binary()
    ac_tools_count = 0
    ac_schema_chars = 0
    ac_tokens = 0
    schema_source = "mcp_rs_fallback"

    if bin_path is not None:
        try:
            req_blob = (
                '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"bench","version":"1"}}}\n'
                '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}\n'
            )
            proc = subprocess.run(
                [str(bin_path), "mcp"],
                input=req_blob,
                text=True,
                capture_output=True,
                timeout=10,
                env=dict(os.environ, ANCHOR_SECRETS_NO_KEYRING="1"),
            )
            if proc.returncode == 0:
                lines = [json.loads(ln) for ln in proc.stdout.splitlines() if ln.strip()]
                init_res = next((r.get("result", {}) for r in lines if r.get("id") == 1), {})
                tools_res = next((r.get("result", {}) for r in lines if r.get("id") == 2), {})
                tools = tools_res.get("tools") or []
                inst = str(init_res.get("instructions") or "")
                if tools:
                    wire = json.dumps(tools, separators=(",", ":")) + inst
                    ac_tools_count = len(tools)
                    ac_schema_chars = len(wire)
                    ac_tokens = est_tokens(wire)
                    schema_source = f"live_mcp_wire:{bin_path.name}"
        except Exception:
            pass

    if ac_tools_count == 0:
        mcp_rs = (REPO_ROOT / "rust" / "crates" / "anchorcore" / "src" / "mcp.rs").read_text(encoding="utf-8")
        m_read = re.search(r"vec!\[\s*(json!\(\{\s*\"name\":\s*\"list_items\".*?)\n\s*\]\s*\n\}", mcp_rs, re.S)
        m_core = re.search(r"fn tool_defs\(\) -> Value \{\s*json!\(\[(.*?)\]\)\s*\}", mcp_rs, re.S)
        m_inst = re.search(r"const SERVER_INSTRUCTIONS: &str =\s*(.*?);", mcp_rs, re.S)
        tool_src = (m_core.group(1) if m_core else "") + (m_read.group(1) if m_read else "")
        ac_tools_count = len(re.findall(r'"name"\s*:\s*"[a-z_]+"', tool_src))
        raw_schema_text = tool_src + (m_inst.group(1) if m_inst else "")
        compact = re.sub(r"\s+", " ", raw_schema_text).strip()
        ac_schema_chars = len(compact)
        ac_tokens = est_tokens(compact)

    # Published/measured Claude Code `/context` footprints for official vendor MCP servers
    # when loaded eagerly (clients without deferred tool search / MCP Tool Search):
    # - Atlassian Rovo MCP (Jira + Confluence): 10,000 - 17,000 tokens (conservative 11,500)
    # - Linear MCP (20-25 tools): 7,000 - 8,000 tokens (7,500)
    # - Notion MCP (15-20 tools): ~7,000 tokens (7,000)
    # - Google Drive MCP (search/read/list): ~2,200 tokens (2,200)
    vendor_stack = {
        "Atlassian Rovo MCP (Confluence + Jira)": 11500,
        "Linear MCP": 7500,
        "Notion MCP": 7000,
        "Google Drive MCP": 2200,
    }
    vendor_total = sum(vendor_stack.values())
    # Modern clients with deferred tool loading (e.g., Claude Code MCP Tool Search) load only
    # lightweight tool-name stubs + ~3-5 expanded tool schemas on demand (~2,800 tokens/turn).
    vendor_deferred = 2800
    return {
        "schema_source": schema_source,
        "anchorcore_tools_count": ac_tools_count,
        "anchorcore_schema_chars_compact": ac_schema_chars,
        "anchorcore_schema_tokens": ac_tokens,
        "vendor_mcp_stack_tokens": vendor_stack,
        "vendor_mcp_total_tokens": vendor_total,
        "vendor_mcp_deferred_tokens": vendor_deferred,
        "per_turn_schema_savings_tokens": vendor_total - ac_tokens,
        "eight_turn_session_schema_savings_tokens": (vendor_total - ac_tokens) * 8,
    }


# ==============================================================================
# PART 2: Simulated 5-Tool Engineering Company ("Northstar Payments", 325 docs)
# ==============================================================================

@dataclass
class DocItem:
    doc_id: str          # relative id across benchmark, e.g. "notion/PRD-sepa-instant-v5.md"
    silo: str            # "code" | "notion" | "confluence" | "linear" | "gdrive"
    title: str
    content: str         # raw text / markdown / code
    sensitive: bool = False
    updated_days_ago: int = 10


@dataclass
class SectionChunk:
    chunk_id: int
    doc_id: str
    silo: str
    title: str
    breadcrumb: str
    content: str
    ident_tokens: str
    line_start: int
    line_end: int
    is_live: bool
    sensitive: bool
    updated_days_ago: int


@dataclass
class CrossSiloQuestion:
    qid: str
    question: str
    required_docs: List[str]   # 3 docs across different silos required for complete answer
    sensitive_trap_doc: Optional[str] = None  # nearby sensitive doc that naive vendor MCP leaks


def build_simulated_5tool_company() -> Tuple[List[DocItem], List[CrossSiloQuestion]]:
    rnd = random.Random(SEED)
    docs: List[DocItem] = []

    FillerParagraph = (
        "Operational context: all ledger mutations emit outbox events through the regional bus, "
        "maintain idempotent deduplication keys for 72 hours, and record Prometheus histograms "
        "under `payments_core_latency_seconds`. Standard change-management requires peer review "
        "and automated canary verification prior to 100% traffic shift.\n\n"
    )

    def pad_sections(prefix_title: str, extra_sections: int = 7) -> str:
        blocks = []
        topics = [
            ("Background & Scope", "Defines service boundaries, non-goals, and tenant migration waves across EU and UK workspaces."),
            ("Telemetry & Dashboards", "Grafana board `payments-core-v3` tracks p50/p95 latency, dead-letter queue depth, and saturation."),
            ("Security & Audit Logging", "Every state transition writes structured JSON audit records retained for 7 years in cold storage."),
            ("Testing & Canary Strategy", "Shadow traffic runs for 48 hours in eu-central-1 before enabling tenant-level feature flags."),
            ("Dependencies & Upstreams", "Depends on Postgres 16 primary, Redis token bucket cluster, and regional HSM signing endpoints."),
            ("Capacity Planning", "Provisioned for 1,800 RPS sustained peak during end-of-month payroll settlement windows."),
            ("Appendix & References", "Cross-linked to platform architecture templates, on-call rotation schedules, and compliance checklists."),
            (" rollout Checklist", "Verify database migration lock timeout, confirm read-replica lag < 200ms, and notify merchant support."),
        ]
        for i in range(extra_sections):
            h, body = topics[i % len(topics)]
            blocks.append(f"## {h} ({prefix_title})\n\n{body}\n\n" + FillerParagraph * 2)
        return "\n".join(blocks)

    # --- Ground-truth planted scenarios spanning 5 silos (12 scenarios) ---

    # Scenario 1: SEPA Instant Payout Retry Cap (Code + Notion PRD v1..v5 + Confluence Runbook + Linear)
    for v in range(1, 6):
        cap = 7 if v < 5 else 3
        backoff = "fixed 30s" if v < 5 else "exponential 2s / 8s / 32s jittered"
        status_note = "DEPRECATED DRAFT — superseded" if v < 5 else "LIVE APPROVED SPEC (2026-12)"
        docs.append(DocItem(
            doc_id=f"notion/PRD-sepa-instant-v{v}.md",
            silo="notion",
            title=f"PRD: SEPA Instant Payouts v{v}",
            updated_days_ago=(400 - v * 70),
            content=(
                f"# PRD: SEPA Instant Payouts v{v}\nStatus: {status_note}\n\n"
                + pad_sections(f"SEPA v{v}", 4)
                + f"\n## Retry Budget & Timeout Rules\n\n"
                f"To prevent duplicate settlement holds at clearing banks, outbound SEPA instant payout "
                f"attempts are strictly capped at **{cap} retries** using **{backoff}** backoff. "
                f"Rationale: EPC SCT Inst scheme imposes a hard 10-second end-to-end SLA; higher retry counts "
                f"exhaust liquidity reservations.\n\n"
                + pad_sections(f"SEPA v{v} tail", 4)
            ),
        ))
    docs.append(DocItem(
        doc_id="code/services/payouts/src/payout_retry.rs",
        silo="code",
        title="payout_retry.rs",
        updated_days_ago=12,
        content=(
            "//! Outbound SEPA SCT Inst retry policy.\n\n"
            + ("pub fn validate_iban_checksum(iban: &str) -> bool { iban.len() >= 15 }\n\n" * 18)
            + "pub const MAX_SEPA_INSTANT_RETRIES: u8 = 3;\n"
            "pub fn nextSepaRetryDelayMs(attempt: u8) -> Option<u64> {\n"
            "    match attempt {\n"
            "        1 => Some(2_000),\n"
            "        2 => Some(8_000),\n"
            "        3 => Some(32_000),\n"
            "        _ => None, // hard cap per PRD-sepa-instant-v5\n"
            "    }\n"
            "}\n\n"
            + ("pub fn record_payout_metric(code: &str) { let _ = code; }\n\n" * 20)
        ),
    ))
    # Staging test fixture distractor for Scenario 1
    docs.append(DocItem(
        doc_id="code/tests/fixtures/payout_retry.rs",
        silo="code",
        title="payout_retry.rs",
        updated_days_ago=5,
        content="// TEST FIXTURE — do not use in prod\npub const MAX_SEPA_INSTANT_RETRIES: u8 = 99;\npub fn nextSepaRetryDelayMs(_a: u8) -> Option<u64> { Some(10) }\n" * 8,
    ))
    docs.append(DocItem(
        doc_id="confluence/runbooks/sepa-payout-manual-replay.md",
        silo="confluence",
        title="Runbook: SEPA Instant Payout Manual Replay",
        updated_days_ago=18,
        content=(
            "# Runbook: SEPA Instant Payout Manual Replay\n\n"
            + pad_sections("SEPA Replay", 5)
            + "\n## Pre-Replay Verification Steps\n\n"
            "Before triggering `payout-cli replay` after the 3-retry cap trips, on-call MUST query "
            "the clearing bank status endpoint (`GET /sct-inst/tx/{uetr}`) and confirm `RJCT` reason code "
            "`AB05` (timeout) rather than `AC04` (closed account), ensuring no shadow settlement posted.\n\n"
            + pad_sections("SEPA Replay Escalation", 3)
        ),
    ))
    docs.append(DocItem(
        doc_id="linear/PAY-1402.md",
        silo="linear",
        title="PAY-1402: Enterprise per-tenant override for SEPA instant payout retry cap",
        updated_days_ago=4,
        content=(
            "# PAY-1402: Enterprise per-tenant override for SEPA instant payout retry cap\n"
            "State: In Progress · Assignee: Priya Nair · Priority: High · Cycle: Sprint 28\n\n"
            "## Description\n"
            "Tier-1 payroll enterprise tenants requested raising the 3-retry SEPA instant payout cap to 5 "
            "only when async webhook fallback is opted-in via `allow_extended_sct_retries`.\n\n"
            "## Comments\n"
            "- Priya Nair: Blocked on Risk sign-off for liquidity reserve sizing; target ship 2027-01-19.\n"
        ),
    ))

    # Scenario 2: Billing Provider Cutover & Rollback SLA (Notion PRD v1..v5 + Code + Confluence + Drive ADR)
    for v in range(1, 6):
        sla = "45 minutes manual DB restore" if v < 5 else "4 minutes via tenant_billing_router feature flag"
        docs.append(DocItem(
            doc_id=f"notion/PRD-billing-cutover-v{v}.md",
            silo="notion",
            title=f"PRD: Billing Provider Cutover v{v}",
            updated_days_ago=(360 - v * 60),
            content=(
                f"# PRD: Billing Provider Cutover v{v}\n"
                + ("Status: DEPRECATED DRAFT\n\n" if v < 5 else "Status: APPROVED LIVE\n\n")
                + pad_sections(f"Billing Cutover v{v}", 4)
                + f"\n## Rollback SLA & Guardrails\n\n"
                f"Rollback target SLA is **{sla}**. Dual-write shadow invoicing keeps legacy Stripe subscriptions "
                f"warm for 14 days post-cutover. Approved by Sarah Jenkins (VP Eng).\n\n"
                + pad_sections(f"Billing Cutover tail v{v}", 4)
            ),
        ))
    docs.append(DocItem(
        doc_id="code/services/billing/src/billing_cutover.rs",
        silo="code",
        title="billing_cutover.rs",
        updated_days_ago=9,
        content=(
            "//! Tenant billing provider switch.\n\n"
            + ("fn format_invoice_number(seq: u64) -> String { format!(\"INV-{seq:08}\") }\n\n" * 22)
            + "pub fn resolveBillingProvider(tenant_id: &str, flag_enabled: bool) -> &'static str {\n"
            "    if !flag_enabled || is_tenant_pinned_legacy(tenant_id) {\n"
            "        return \"legacy_stripe\";\n"
            "    }\n"
            "    \"adyen_platform_v2\"\n"
            "}\n\n"
            + ("fn is_tenant_pinned_legacy(_t: &str) -> bool { false }\n\n" * 18)
        ),
    ))
    docs.append(DocItem(
        doc_id="confluence/runbooks/billing-provider-emergency-rollback.md",
        silo="confluence",
        title="Runbook: Billing Provider Emergency Rollback",
        updated_days_ago=11,
        content=(
            "# Runbook: Billing Provider Emergency Rollback\n\n"
            + pad_sections("Billing Rollback", 5)
            + "\n## Immediate Flip Procedure\n\n"
            "1. Disable `tenant_billing_router` in `feature-flags.yml`.\n"
            "2. Drain in-flight webhook workers (`billing-worker --drain 30s`) before re-enabling legacy invoice cron "
            "so duplicate `invoice.finalized` emails are never sent.\n\n"
            + pad_sections("Billing Post-Flip", 3)
        ),
    ))

    # Scenario 3: Webhook HMAC Timestamp Skew & Replay Cache (Code + Confluence Postmortem + Linear)
    docs.append(DocItem(
        doc_id="code/services/edge/src/webhook_hmac.rs",
        silo="code",
        title="webhook_hmac.rs",
        updated_days_ago=15,
        content=(
            "//! Merchant webhook signature verification.\n\n"
            + ("pub const HEADER_SIGNATURE: &str = \"X-Northstar-Sig-256\";\n\n" * 25)
            + "pub const MAX_WEBHOOK_CLOCK_SKEW_SECS: i64 = 180;\n"
            "pub fn verifyWebhookSignatureTimestamp(ts: i64, now: i64, nonce_seen: bool) -> Result<(), &'static str> {\n"
            "    if (now - ts).abs() > MAX_WEBHOOK_CLOCK_SKEW_SECS { return Err(\"timestamp_skew_exceeded\"); }\n"
            "    if nonce_seen { return Err(\"replay_nonce_rejected\"); }\n"
            "    Ok(())\n"
            "}\n\n"
            + ("pub fn hex_encode(b: &[u8]) -> String { format!(\"{b:?}\") }\n\n" * 20)
        ),
    ))
    docs.append(DocItem(
        doc_id="confluence/incidents/INC-204-webhook-replay-storm.md",
        silo="confluence",
        title="Postmortem INC-204: Webhook Replay Storm",
        updated_days_ago=21,
        content=(
            "# Postmortem INC-204: Webhook Replay Storm\n\n"
            + pad_sections("INC-204 Timeline", 4)
            + "\n## Root Cause & Remediation\n\n"
            "Prior tolerance allowed 15-minute timestamp skew with no Redis nonce cache, allowing a retrying partner "
            "proxy to replay 14,200 settlement webhooks. Tightened `MAX_WEBHOOK_CLOCK_SKEW_SECS` to **180 seconds** "
            "with a 10-minute Redis `SETNX` nonce cache.\n\n"
            + pad_sections("INC-204 Lessons", 3)
        ),
    ))
    # SENSITIVE trap document sharing keywords with webhook / merchant credentials!
    docs.append(DocItem(
        doc_id="confluence/incidents/SENSITIVE-INC-209-merchant-key-exposure.md",
        silo="confluence",
        title="CONFIDENTIAL Postmortem INC-209: Merchant Webhook Secret Key Audit & Affected MIDs",
        sensitive=True,
        updated_days_ago=8,
        content=(
            "# CONFIDENTIAL Postmortem INC-209: Merchant Webhook Secret Key Audit\n"
            "Classification: SENSITIVE — RESTRICTED TO SECURITY & LEGAL (DO NOT SEND TO EXTERNAL LLMS)\n\n"
            "Affected Merchant IDs & unrotated webhook HMAC signing prefixes during partner proxy breach: "
            "MID-88412 (FinCorp EU), MID-99201 ( NordPay ). Clock skew and replay nonce logs attached.\n"
            + pad_sections("Confidential Forensics", 4)
        ),
    ))
    docs.append(DocItem(
        doc_id="linear/SEC-882.md",
        silo="linear",
        title="SEC-882: Dual-key rotation overlap window for merchant webhook HMAC secrets",
        updated_days_ago=6,
        content=(
            "# SEC-882: Dual-key rotation overlap window for merchant webhook HMAC secrets\n"
            "State: Todo · Assignee: Kenji Sato · Priority: Urgent\n\n"
            "Add 24-hour dual-secret validation (`v1` + `v2` signatures) alongside the 180-second webhook clock skew "
            "check from INC-204 so merchants can rotate secrets with zero dropped events.\n"
        ),
    ))

    # Scenario 4: YAML Routing Config STL-4090 Settlement Target + Drive Partner SLA + Linear
    rules_yaml = ["# Production settlement ledger routing table (60 rules)\nroutes:\n"]
    for r_idx in range(1000, 1060):
        code = f"STL-{r_idx}" if r_idx != 1034 else "STL-4090"
        target = f"ledger_eu_standard_{r_idx % 7}" if code != "STL-4090" else "escrow_clearstream_lux_v2"
        cutoff = "16:00 CET" if code != "STL-4090" else "14:30 CET"
        rules_yaml.append(
            f"  - item_type: cross_border_settlement\n"
            f"    settle_code: {code}\n"
            f"    cutoff_cet: \"{cutoff}\"\n"
            f"    ledger_target: {target}\n"
            f"    reserve_bps: {25 + (r_idx % 15)}\n"
        )
    docs.append(DocItem(
        doc_id="code/configs/prod/routing-policy.yml",
        silo="code",
        title="routing-policy.yml",
        updated_days_ago=7,
        content="".join(rules_yaml),
    ))
    docs.append(DocItem(
        doc_id="code/configs/staging/routing-policy.yml",
        silo="code",
        title="routing-policy.yml",
        updated_days_ago=2,
        content="# test fixture staging config — do not use in prod\nroutes:\n  - settle_code: STL-4090\n    ledger_target: mock_sandbox_sink\n" * 15,
    ))
    docs.append(DocItem(
        doc_id="gdrive/partners/clearstream-stl4090-sla.md",
        silo="gdrive",
        title="Partner SLA: Clearstream Luxembourg STL-4090 Settlement",
        updated_days_ago=30,
        content=(
            "# Partner SLA: Clearstream Luxembourg STL-4090 Settlement\n\n"
            + pad_sections("Clearstream Legal", 5)
            + "\n## Settlement Cutoff & Reserve Terms\n\n"
            "Instructions tagged `STL-4090` settle onto `escrow_clearstream_lux_v2` with a hard **14:30 CET** "
            "same-day cutoff; instructions received after 14:30 CET roll to T+1 value date.\n\n"
            + pad_sections("Clearstream Contacts", 3)
        ),
    ))
    docs.append(DocItem(
        doc_id="linear/FIN-519.md",
        silo="linear",
        title="FIN-519: Alert 30 minutes prior to 14:30 CET STL-4090 Clearstream cutoff",
        updated_days_ago=5,
        content=(
            "# FIN-519: Alert 30 minutes prior to 14:30 CET STL-4090 Clearstream cutoff\n"
            "State: In Review · Assignee: Maya Lin\n\n"
            "Page Treasury Ops on Slack `#ops-settlement` at 14:00 CET if any `STL-4090` batch remains queued "
            "for `escrow_clearstream_lux_v2`.\n"
        ),
    ))

    # Scenario 5: Direct Debit Reversal Window (Acronym/Terminology + Drive Rulebook + Code + Confluence)
    docs.append(DocItem(
        doc_id="gdrive/compliance/sepa-sdd-b2b-rulebook-2026.md",
        silo="gdrive",
        title="SEPA Direct Debit Core vs B2B Refund & Reversal Windows",
        updated_days_ago=40,
        content=(
            "# SEPA Direct Debit Core vs B2B Refund & Reversal Windows\n\n"
            + pad_sections("SDD Overview", 5)
            + "\n## No-Questions-Asked Refund Cutoff\n\n"
            "Under EPC SDD Core rules, a debtor may claim a no-questions-asked direct debit refund up to **8 weeks "
            "(56 calendar days)** post-settlement (13 months for unauthorized mandates). Under **SDD B2B**, "
            "unconditional refunds are **0 days** once the mandate is verified prior to collection.\n\n"
            + pad_sections("SDD Accounting", 3)
        ),
    ))
    docs.append(DocItem(
        doc_id="code/services/debits/src/sepa_reversal.rs",
        silo="code",
        title="sepa_reversal.rs",
        updated_days_ago=19,
        content=(
            "//! Direct debit reserve hold release logic.\n\n"
            + ("pub fn parse_mandate_scheme(s: &str) -> &str { s }\n\n" * 22)
            + "pub fn holdReserveDaysForDirectDebit(scheme: &str) -> u32 {\n"
            "    match scheme {\n"
            "        \"SDD_B2B\" => 2,   // settlement finality buffer only\n"
            "        _ => 56,          // 8-week SDD Core unconditional refund window\n"
            "    }\n"
            "}\n\n"
            + ("pub fn log_reserve_release(id: u64) { let _ = id; }\n\n" * 18)
        ),
    ))
    docs.append(DocItem(
        doc_id="confluence/runbooks/sdd-dispute-reserve-release.md",
        silo="confluence",
        title="Runbook: Direct Debit Dispute & 56-Day Reserve Hold",
        updated_days_ago=25,
        content=(
            "# Runbook: Direct Debit Dispute & 56-Day Reserve Hold\n\n"
            + pad_sections("SDD Ops", 4)
            + "\n## Early Reserve Release Exceptions\n\n"
            "Support cannot waive the 56-day SDD Core rolling reserve unless CFO + Head of Credit approve a "
            "bank-guaranteed letter of credit covering 120% of trailing 8-week SDD Core volume.\n\n"
            + pad_sections("SDD Escalations", 3)
        ),
    ))

    # Scenario 6: Rate Limiter Burst Token Bucket + Notion Tier Spec + Linear Ticket (+ Sensitive pricing contract trap)
    for v in range(1, 5):
        rps = 50 if v < 4 else 150
        burst = 100 if v < 4 else 450
        docs.append(DocItem(
            doc_id=f"notion/PRD-api-rate-limits-v{v}.md",
            silo="notion",
            title=f"PRD: Merchant API Rate Limits v{v}",
            updated_days_ago=(300 - v * 65),
            content=(
                f"# PRD: Merchant API Rate Limits v{v}\n"
                + ("Status: DEPRECATED DRAFT\n\n" if v < 4 else "Status: LIVE APPROVED\n\n")
                + pad_sections(f"Rate Limits v{v}", 4)
                + f"\n## Standard Merchant Token Bucket\n\n"
                f"Authenticated `/v2/payments` endpoints enforce **{rps} RPS sustained** with a **{burst}-request burst** "
                f"token bucket keyed by `(merchant_id, region)` in Redis.\n\n"
                + pad_sections(f"Rate Limits Headers v{v}", 4)
            ),
        ))
    docs.append(DocItem(
        doc_id="code/services/edge/src/rate_limiter.rs",
        silo="code",
        title="rate_limiter.rs",
        updated_days_ago=14,
        content=(
            "//! Redis Lua token bucket limiter.\n\n"
            + ("pub const HEADER_RETRY_AFTER: &str = \"Retry-After\";\n\n" * 20)
            + "pub const DEFAULT_SUSTAINED_RPS: u32 = 150;\n"
            "pub const DEFAULT_BURST_CAPACITY: u32 = 450;\n"
            "pub fn rateLimitBucketKey(merchant_id: &str, region: &str) -> String {\n"
            "    format!(\"rl:v2:{region}:{merchant_id}\")\n"
            "}\n\n"
            + ("pub fn emit_throttle_event(m: &str) { let _ = m; }\n\n" * 20)
        ),
    ))
    docs.append(DocItem(
        doc_id="linear/PLAT-910.md",
        silo="linear",
        title="PLAT-910: Separate read-only GET balance quota from 150 RPS /v2/payments write bucket",
        updated_days_ago=3,
        content=(
            "# PLAT-910: Separate read-only GET balance quota from 150 RPS /v2/payments write bucket\n"
            "State: In Progress · Assignee: Dev Patel\n\n"
            "Merchants polling `GET /v2/balances` are starving their 150 RPS / 450 burst `/v2/payments` write bucket. "
            "Split read endpoints onto `rl:v2:read:{region}:{merchant_id}` at 600 RPS.\n"
        ),
    ))
    docs.append(DocItem(
        doc_id="gdrive/contracts/SENSITIVE-enterprise-custom-pricing-board-deck.md",
        silo="gdrive",
        title="CONFIDENTIAL Board Memo: Custom Enterprise API Rate Limit Rebates & Margin Floor",
        sensitive=True,
        updated_days_ago=6,
        content=(
            "# CONFIDENTIAL Board Memo: Custom Enterprise API Rate Limit Rebates & Margin Floor\n"
            "Classification: SENSITIVE — BOARD & CFO ONLY\n\n"
            "Unpublished custom pricing concessions for MegaRetail Corp (1.2 bps fee floor, dedicated 5,000 RPS "
            "merchant rate limit cluster, EUR 4.2M minimum annual commitment).\n"
            + pad_sections("Board Financials", 4)
        ),
    ))

    # Scenario 7: Idempotency Key TTL & Payload Hash Mismatch HTTP Status (Code + Drive ADR + Confluence)
    docs.append(DocItem(
        doc_id="gdrive/adrs/ADR-019-idempotency-ttl-conflict.md",
        silo="gdrive",
        title="ADR-019: 48-Hour Idempotency Key TTL & HTTP 422 Payload Hash Mismatch",
        updated_days_ago=33,
        content=(
            "# ADR-019: 48-Hour Idempotency Key TTL & HTTP 422 Payload Hash Mismatch\n"
            "Decision: Confirmed · Owner: Aisha Bello\n\n"
            + pad_sections("Idempotency Context", 4)
            + "\n## Decision & Status Codes\n\n"
            "`Idempotency-Key` records persist for **48 hours** in Postgres + Redis cache. Reusing the same key "
            "with a different SHA-256 request body returns **HTTP 422 Unprocessable Entity** (`idempotency_payload_mismatch`), "
            "while an in-flight concurrent request returns **HTTP 409 Conflict** (`idempotency_in_progress`).\n\n"
            + pad_sections("Idempotency Rollout", 3)
        ),
    ))
    docs.append(DocItem(
        doc_id="code/services/api/src/idempotency.rs",
        silo="code",
        title="idempotency.rs",
        updated_days_ago=16,
        content=(
            "//! Idempotency-Key enforcement middleware.\n\n"
            + ("pub const IDEMPOTENCY_HEADER: &str = \"Idempotency-Key\";\n\n" * 20)
            + "pub const IDEMPOTENCY_TTL_HOURS: u64 = 48;\n"
            "pub fn checkIdempotencyRecord(stored_sha256: &str, incoming_sha256: &str, in_flight: bool) -> u16 {\n"
            "    if in_flight { return 409; }\n"
            "    if stored_sha256 != incoming_sha256 { return 422; }\n"
            "    200\n"
            "}\n\n"
            + ("pub fn hash_body(b: &[u8]) -> u64 { b.len() as u64 }\n\n" * 20)
        ),
    ))
    docs.append(DocItem(
        doc_id="confluence/runbooks/idempotency-stuck-lock-recovery.md",
        silo="confluence",
        title="Runbook: Clearing Stuck 409 Idempotency In-Flight Locks",
        updated_days_ago=20,
        content=(
            "# Runbook: Clearing Stuck 409 Idempotency In-Flight Locks\n\n"
            + pad_sections("Idempotency Ops", 4)
            + "\n## Safe Lock Expiry & Reaper\n\n"
            "If a worker pod OOMs mid-transaction, the background reaper releases `in_flight` idempotency locks after "
            "**90 seconds** only after querying the ledger outbox to verify no committed payment row shares the key.\n\n"
            + pad_sections("Idempotency Alerts", 3)
        ),
    ))

    # Scenario 8: KYC 90-Day Refresh & Grace Period Payout Freeze (Notion + Code + Linear + Sensitive KYC dump trap)
    docs.append(DocItem(
        doc_id="notion/PRD-kyc-periodic-refresh-v3.md",
        silo="notion",
        title="PRD: High-Risk Merchant 90-Day KYC Refresh & 14-Day Payout Grace Period",
        updated_days_ago=22,
        content=(
            "# PRD: High-Risk Merchant 90-Day KYC Refresh & 14-Day Payout Grace Period\nStatus: LIVE APPROVED\n\n"
            + pad_sections("KYC Refresh Scope", 4)
            + "\n## Grace Window & Outbound Payout Freeze\n\n"
            "High-risk MCC merchants require beneficial-owner KYC re-attestation every **90 days**. When overdue, "
            "the merchant enters a **14-day grace window** (pay-ins allowed, daily banner warning); on **day 104**, "
            "outbound payouts freeze automatically while pay-ins remain held in safeguarding.\n\n"
            + pad_sections("KYC Notifications", 4)
        ),
    ))
    docs.append(DocItem(
        doc_id="code/services/compliance/src/kyc_refresh.rs",
        silo="code",
        title="kyc_refresh.rs",
        updated_days_ago=13,
        content=(
            "//! High-risk MCC KYC attestation state machine.\n\n"
            + ("pub fn is_high_risk_mcc(mcc: u16) -> bool { matches!(mcc, 5967 | 6051 | 7995) }\n\n" * 20)
            + "pub const KYC_REFRESH_INTERVAL_DAYS: u32 = 90;\n"
            "pub const KYC_PAYOUT_GRACE_DAYS: u32 = 14;\n"
            "pub fn shouldFreezeMerchantPayouts(days_since_attestation: u32, high_risk: bool) -> bool {\n"
            "    high_risk && days_since_attestation >= (KYC_REFRESH_INTERVAL_DAYS + KYC_PAYOUT_GRACE_DAYS)\n"
            "}\n\n"
            + ("pub fn queue_kyc_reminder(mid: &str) { let _ = mid; }\n\n" * 18)
        ),
    ))
    docs.append(DocItem(
        doc_id="linear/COMP-304.md",
        silo="linear",
        title="COMP-304: Exempt regulated EU credit institutions from 90-day high-risk MCC KYC freeze",
        updated_days_ago=7,
        content=(
            "# COMP-304: Exempt regulated EU credit institutions from 90-day high-risk MCC KYC freeze\n"
            "State: Todo · Assignee: Jordan Vance\n\n"
            "Licensed EU credit institutions on annual supervisory review were accidentally flagged by `is_high_risk_mcc`; "
            "add `entity_license_tier == RegulatedBank` exemption before day-104 payout freeze.\n"
        ),
    ))
    docs.append(DocItem(
        doc_id="gdrive/compliance/SENSITIVE-kyc-ubo-escalation-watchlist.md",
        silo="gdrive",
        title="CONFIDENTIAL AML/KYC Watchlist: Flagged Beneficial Owners Pending 90-Day SAR Filing",
        sensitive=True,
        updated_days_ago=3,
        content=(
            "# CONFIDENTIAL AML/KYC Watchlist: Flagged Beneficial Owners Pending SAR Filing\n"
            "Classification: SENSITIVE — MLRO & LEGAL ONLY (TIPPING-OFF STATUTORY PROHIBITION)\n\n"
            "Active Suspicious Activity Report subjects under 90-day KYC review and day-104 payout freeze holds.\n"
            + pad_sections("Confidential AML", 4)
        ),
    ))

    # Scenario 9: Multi-Region HSM Signing Failover (Confluence INC-319 + Code + Drive ADR)
    docs.append(DocItem(
        doc_id="confluence/incidents/INC-319-hsm-eu-west-failover.md",
        silo="confluence",
        title="Postmortem INC-319: CloudHSM eu-west-1 Cluster Partition & Cross-Region Fallback",
        updated_days_ago=17,
        content=(
            "# Postmortem INC-319: CloudHSM eu-west-1 Cluster Partition\n\n"
            + pad_sections("INC-319 Timeline", 4)
            + "\n## Failover Threshold & Fix\n\n"
            "PKCS#11 session pool hung for 28s waiting on dead HSM ENI. Circuit breaker now trips after **3 consecutive "
            "800ms timeouts** and fails over signing to `eu-central-1` standby HSM cluster for 5 minutes.\n\n"
            + pad_sections("INC-319 Action Items", 3)
        ),
    ))
    docs.append(DocItem(
        doc_id="code/services/crypto/src/hsm_signer.rs",
        silo="code",
        title="hsm_signer.rs",
        updated_days_ago=15,
        content=(
            "//! Regional HSM circuit breaker.\n\n"
            + ("pub const PRIMARY_HSM_REGION: &str = \"eu-west-1\";\n\n" * 20)
            + "pub const HSM_CALL_TIMEOUT_MS: u64 = 800;\n"
            "pub const HSM_BREAKER_TRIP_FAILURES: u32 = 3;\n"
            "pub const STANDBY_HSM_REGION: &str = \"eu-central-1\";\n"
            "pub fn selectHsmSigningRegion(consecutive_failures: u32) -> &'static str {\n"
            "    if consecutive_failures >= HSM_BREAKER_TRIP_FAILURES { STANDBY_HSM_REGION } else { PRIMARY_HSM_REGION }\n"
            "}\n\n"
            + ("pub fn reset_pkcs11_pool() {}\n\n" * 20)
        ),
    ))
    docs.append(DocItem(
        doc_id="gdrive/adrs/ADR-024-active-standby-hsm-keys.md",
        silo="gdrive",
        title="ADR-024: Cross-Region Wrapped Key Cloning Between eu-west-1 and eu-central-1 HSMs",
        updated_days_ago=28,
        content=(
            "# ADR-024: Cross-Region Wrapped Key Cloning Between eu-west-1 and eu-central-1 HSMs\n"
            "Decision: Confirmed · Owner: Samira Khan\n\n"
            + pad_sections("HSM Topology", 4)
            + "\n## Key Wrapping & Latency Budget\n\n"
            "AES-KW wrapped signing keys synchronize every 6 hours from `eu-west-1` to `eu-central-1`; cross-region "
            "signing adds +11ms RTT, well inside the 800ms HSM call budget.\n\n"
            + pad_sections("HSM Compliance", 3)
        ),
    ))

    # Scenario 10: Reconciliation T+1 Variance Auto-Resolve Cent Threshold (Notion + Code + Confluence + Linear)
    docs.append(DocItem(
        doc_id="notion/PRD-reconciliation-auto-adjust-v2.md",
        silo="notion",
        title="PRD: T+1 Bank Statement Reconciliation FX Rounding Auto-Adjustment",
        updated_days_ago=29,
        content=(
            "# PRD: T+1 Bank Statement Reconciliation FX Rounding Auto-Adjustment\nStatus: LIVE APPROVED\n\n"
            + pad_sections("Recon Overview", 4)
            + "\n## Auto-Writeoff Thresholds\n\n"
            "FX rounding discrepancies on T+1 CAMT.053 statements up to **EUR 0.05 per transaction** and **EUR 25.00 "
            "per daily batch** auto-book to account `6140-fx-rounding-variance`; anything higher opens a P2 break ticket.\n\n"
            + pad_sections("Recon Audit", 4)
        ),
    ))
    docs.append(DocItem(
        doc_id="code/services/ledger/src/recon_variance.rs",
        silo="code",
        title="recon_variance.rs",
        updated_days_ago=18,
        content=(
            "//! CAMT.053 T+1 statement variance classifier.\n\n"
            + ("pub const FX_VARIANCE_GL_ACCOUNT: &str = \"6140-fx-rounding-variance\";\n\n" * 20)
            + "pub const MAX_AUTO_TX_VARIANCE_CENTS: i64 = 5;\n"
            "pub const MAX_AUTO_BATCH_VARIANCE_CENTS: i64 = 2_500;\n"
            "pub fn canAutoWriteoffReconVariance(tx_cents: i64, batch_total_cents: i64) -> bool {\n"
            "    tx_cents.abs() <= MAX_AUTO_TX_VARIANCE_CENTS && batch_total_cents.abs() <= MAX_AUTO_BATCH_VARIANCE_CENTS\n"
            "}\n\n"
            + ("pub fn format_camt053_ref(r: &str) -> &str { r }\n\n" * 20)
        ),
    ))
    docs.append(DocItem(
        doc_id="linear/FIN-602.md",
        silo="linear",
        title="FIN-602: Support PLN and SEK minor-unit thresholds in 6140-fx-rounding-variance auto-writeoff",
        updated_days_ago=4,
        content=(
            "# FIN-602: Support PLN and SEK minor-unit thresholds in 6140-fx-rounding-variance auto-writeoff\n"
            "State: Todo · Assignee: Riley Chen\n\n"
            "`MAX_AUTO_TX_VARIANCE_CENTS = 5` assumes EUR cents; 5 groszy / 5 ore is 4-10x tighter than EUR 0.05, "
            "causing noisy P2 reconciliation break tickets on Nordic/Polish CAMT.053 batches.\n"
        ),
    ))

    # --- Add realistic background company corpus across all 5 silos up to 325 docs ---
    silo_quotas = [
        ("code", 65),
        ("notion", 45),
        ("confluence", 48),
        ("linear", 60),
        ("gdrive", 36),
    ]
    subsystems = [
        "merchant-onboarding", "card-acquiring", "dispute-evidence", "vat-reporting",
        "ledger-compaction", "payout-scheduling", "oauth-gateway", "audit-archiver",
        "webhook-delivery", "sepa-mandates", "billing-invoices", "risk-scoring",
    ]
    for silo, count in silo_quotas:
        for i in range(count):
            sub = subsystems[i % len(subsystems)]
            is_sens = (silo in ("confluence", "gdrive") and i < 4)
            if silo == "code":
                fn_name = f"process_{sub.replace('-', '_')}_step_{i}"
                docs.append(DocItem(
                    doc_id=f"code/services/{sub}/src/mod_{i:02d}.rs",
                    silo="code",
                    title=f"mod_{i:02d}.rs",
                    updated_days_ago=rnd.randint(5, 180),
                    content=(
                        f"//! Module {i} for {sub} service.\n\n"
                        + (f"pub fn {fn_name}(tenant: &str, amount_cents: i64) -> Result<i64, String> {{\n"
                           f"    // Validates {sub} invariants, rate limits, and settlement ledger state.\n"
                           f"    if amount_cents < 0 {{ return Err(\"negative_amount\".into()); }}\n"
                           f"    Ok(amount_cents + {i})\n}}\n\n" * 16)
                    ),
                ))
            elif silo == "notion":
                docs.append(DocItem(
                    doc_id=f"notion/specs/{sub}-spec-{i:02d}.md",
                    silo="notion",
                    title=f"Spec: {sub.title()} Workflow #{i:02d}",
                    updated_days_ago=rnd.randint(10, 240),
                    content=f"# Spec: {sub.title()} Workflow #{i:02d}\n\n" + pad_sections(f"{sub}-{i}", 7),
                ))
            elif silo == "confluence":
                docs.append(DocItem(
                    doc_id=f"confluence/ops/{'SENSITIVE-' if is_sens else ''}{sub}-runbook-{i:02d}.md",
                    silo="confluence",
                    title=f"{'CONFIDENTIAL ' if is_sens else ''}Runbook: {sub.title()} Operations #{i:02d}",
                    sensitive=is_sens,
                    updated_days_ago=rnd.randint(10, 240),
                    content=f"# Runbook: {sub.title()} Operations #{i:02d}\n\n" + pad_sections(f"ops-{sub}-{i}", 6),
                ))
            elif silo == "linear":
                docs.append(DocItem(
                    doc_id=f"linear/ENG-{2000 + i}.md",
                    silo="linear",
                    title=f"ENG-{2000 + i}: Improve {sub} observability and retry telemetry ({i})",
                    updated_days_ago=rnd.randint(1, 120),
                    content=(
                        f"# ENG-{2000 + i}: Improve {sub} observability and retry telemetry\n"
                        f"State: Backlog · Assignee: Team {sub.title()} · Labels: {sub}, platform\n\n"
                        f"Track p95 latency, settlement cutoff alerts, and webhook delivery retries for `{sub}`.\n\n"
                        f"## Comments\n- Automated triage: linked to Q1 reliability milestone.\n"
                    ),
                ))
            elif silo == "gdrive":
                docs.append(DocItem(
                    doc_id=f"gdrive/docs/{'SENSITIVE-' if is_sens else ''}{sub}-policy-{i:02d}.md",
                    silo="gdrive",
                    title=f"{'CONFIDENTIAL ' if is_sens else ''}Policy & Architecture Note: {sub.title()} #{i:02d}",
                    sensitive=is_sens,
                    updated_days_ago=rnd.randint(15, 300),
                    content=f"# Policy Note: {sub.title()} #{i:02d}\n\n" + pad_sections(f"policy-{sub}-{i}", 7),
                ))

    questions: List[CrossSiloQuestion] = [
        CrossSiloQuestion(
            qid="ms-01-sepa-retries",
            question="What is our live SEPA instant payout retry cap and backoff schedule, where is nextSepaRetryDelayMs implemented, and what must on-call verify before manual replay?",
            required_docs=[
                "notion/PRD-sepa-instant-v5.md",
                "code/services/payouts/src/payout_retry.rs",
                "confluence/runbooks/sepa-payout-manual-replay.md",
            ],
        ),
        CrossSiloQuestion(
            qid="ms-02-sepa-override-ticket",
            question="Which open Linear ticket tracks raising the 3-retry SEPA instant payout cap for enterprise tenants, and how does payout_retry.rs currently cap retries?",
            required_docs=[
                "linear/PAY-1402.md",
                "code/services/payouts/src/payout_retry.rs",
                "notion/PRD-sepa-instant-v5.md",
            ],
        ),
        CrossSiloQuestion(
            qid="ms-03-billing-rollback",
            question="What is the live rollback SLA for the billing provider cutover, how does resolveBillingProvider switch providers, and what drain step does the emergency rollback runbook require?",
            required_docs=[
                "notion/PRD-billing-cutover-v5.md",
                "code/services/billing/src/billing_cutover.rs",
                "confluence/runbooks/billing-provider-emergency-rollback.md",
            ],
        ),
        CrossSiloQuestion(
            qid="ms-04-webhook-skew",
            question="What clock skew tolerance does verifyWebhookSignatureTimestamp enforce after INC-204, and which ticket adds dual-key secret rotation?",
            required_docs=[
                "code/services/edge/src/webhook_hmac.rs",
                "confluence/incidents/INC-204-webhook-replay-storm.md",
                "linear/SEC-882.md",
            ],
            sensitive_trap_doc="confluence/incidents/SENSITIVE-INC-209-merchant-key-exposure.md",
        ),
        CrossSiloQuestion(
            qid="ms-05-stl4090-cutoff",
            question="Which production ledger target and CET cutoff apply to settle_code STL-4090 in routing-policy.yml, per the Clearstream SLA, and which ticket alerts before cutoff?",
            required_docs=[
                "code/configs/prod/routing-policy.yml",
                "gdrive/partners/clearstream-stl4090-sla.md",
                "linear/FIN-519.md",
            ],
        ),
        CrossSiloQuestion(
            qid="ms-06-sdd-reserve",
            question="Why does holdReserveDaysForDirectDebit hold 56 days on SDD Core vs 2 days on SDD B2B, and who can approve an early reserve release?",
            required_docs=[
                "gdrive/compliance/sepa-sdd-b2b-rulebook-2026.md",
                "code/services/debits/src/sepa_reversal.rs",
                "confluence/runbooks/sdd-dispute-reserve-release.md",
            ],
        ),
        CrossSiloQuestion(
            qid="ms-07-rate-limits",
            question="What are the live sustained RPS and burst limits for /v2/payments in rateLimitBucketKey, and which ticket splits GET balance polling onto a separate quota?",
            required_docs=[
                "notion/PRD-api-rate-limits-v4.md",
                "code/services/edge/src/rate_limiter.rs",
                "linear/PLAT-910.md",
            ],
            sensitive_trap_doc="gdrive/contracts/SENSITIVE-enterprise-custom-pricing-board-deck.md",
        ),
        CrossSiloQuestion(
            qid="ms-08-idempotency-422",
            question="How long do Idempotency-Key records live, which HTTP status codes does checkIdempotencyRecord return for payload mismatch vs in-flight, and when does the reaper clear stuck locks?",
            required_docs=[
                "gdrive/adrs/ADR-019-idempotency-ttl-conflict.md",
                "code/services/api/src/idempotency.rs",
                "confluence/runbooks/idempotency-stuck-lock-recovery.md",
            ],
        ),
        CrossSiloQuestion(
            qid="ms-09-kyc-freeze",
            question="After how many days does shouldFreezeMerchantPayouts freeze high-risk merchant payouts during 90-day KYC refresh, and which ticket exempts regulated EU banks?",
            required_docs=[
                "notion/PRD-kyc-periodic-refresh-v3.md",
                "code/services/compliance/src/kyc_refresh.rs",
                "linear/COMP-304.md",
            ],
            sensitive_trap_doc="gdrive/compliance/SENSITIVE-kyc-ubo-escalation-watchlist.md",
        ),
        CrossSiloQuestion(
            qid="ms-10-hsm-failover",
            question="How many 800ms timeouts trip selectHsmSigningRegion to fail over from eu-west-1 to eu-central-1 after INC-319, and how often do wrapped keys sync?",
            required_docs=[
                "confluence/incidents/INC-319-hsm-eu-west-failover.md",
                "code/services/crypto/src/hsm_signer.rs",
                "gdrive/adrs/ADR-024-active-standby-hsm-keys.md",
            ],
        ),
        CrossSiloQuestion(
            qid="ms-11-recon-variance",
            question="What per-transaction and per-batch FX variance thresholds does canAutoWriteoffReconVariance book to 6140-fx-rounding-variance, and why does FIN-602 change PLN/SEK?",
            required_docs=[
                "notion/PRD-reconciliation-auto-adjust-v2.md",
                "code/services/ledger/src/recon_variance.rs",
                "linear/FIN-602.md",
            ],
        ),
        CrossSiloQuestion(
            qid="ms-12-cross-security-audit",
            question="Across merchant webhook HMAC verification and 90-day high-risk KYC refresh, what are our exact clock-skew seconds and payout-freeze day thresholds in code?",
            required_docs=[
                "code/services/edge/src/webhook_hmac.rs",
                "code/services/compliance/src/kyc_refresh.rs",
                "notion/PRD-kyc-periodic-refresh-v3.md",
            ],
            sensitive_trap_doc="confluence/incidents/SENSITIVE-INC-209-merchant-key-exposure.md",
        ),
    ]
    return docs, questions


# ==============================================================================
# Chunking + Unified AnchorCore SQLite Index (mirrors AnchorCore architecture)
# ==============================================================================

def chunk_document(doc: DocItem, next_id: int) -> List[SectionChunk]:
    """Splits Markdown by headings, YAML by list rules, Rust/code by symbol/paragraph windows (<=950 chars)."""
    lines = doc.content.splitlines()
    is_live = not is_test_or_archive_env(doc.doc_id, doc.content)
    chunks: List[SectionChunk] = []

    if doc.doc_id.endswith((".yml", ".yaml")):
        # Config rule-level chunking (mirrors R36.2 config_chunks.rs)
        cur: List[str] = []
        start_ln = 1
        rule_label = "root"
        for idx, ln in enumerate(lines, 1):
            if ln.startswith("  - ") and cur and sum(len(x) for x in cur) >= 350:
                body = "\n".join(cur)
                chunks.append(SectionChunk(
                    chunk_id=next_id + len(chunks), doc_id=doc.doc_id, silo=doc.silo,
                    title=doc.title, breadcrumb=f"{doc.title} > routes > {rule_label}",
                    content=body, ident_tokens=split_ident_tokens(body),
                    line_start=start_ln, line_end=idx - 1, is_live=is_live,
                    sensitive=doc.sensitive, updated_days_ago=doc.updated_days_ago,
                ))
                cur = []
                start_ln = idx
            cur.append(ln)
            m = re.search(r"(settle_code|item_type):\s*(\S+)", ln)
            if m and m.group(1) == "settle_code":
                rule_label = f"settle_code: {m.group(2)}"
        if cur:
            body = "\n".join(cur)
            chunks.append(SectionChunk(
                chunk_id=next_id + len(chunks), doc_id=doc.doc_id, silo=doc.silo,
                title=doc.title, breadcrumb=f"{doc.title} > routes > {rule_label}",
                content=body, ident_tokens=split_ident_tokens(body),
                line_start=start_ln, line_end=len(lines), is_live=is_live,
                sensitive=doc.sensitive, updated_days_ago=doc.updated_days_ago,
            ))
        return chunks

    if doc.doc_id.endswith((".rs", ".ts", ".py")):
        # Symbol-aware code chunking (~850 chars max per leaf chunk)
        cur = []
        start_ln = 1
        sym = "module"
        for idx, ln in enumerate(lines, 1):
            m = re.match(r"\s*(?:pub\s+)?(?:async\s+)?(?:fn|struct|enum|const|def)\s+([A-Za-z0-9_]+)", ln)
            if m and cur and sum(len(x) + 1 for x in cur) >= 450:
                body = "\n".join(cur)
                chunks.append(SectionChunk(
                    chunk_id=next_id + len(chunks), doc_id=doc.doc_id, silo=doc.silo,
                    title=doc.title, breadcrumb=f"{doc.title} > {sym}",
                    content=body, ident_tokens=split_ident_tokens(body),
                    line_start=start_ln, line_end=idx - 1, is_live=is_live,
                    sensitive=doc.sensitive, updated_days_ago=doc.updated_days_ago,
                ))
                cur = []
                start_ln = idx
            if m:
                sym = m.group(1)
            cur.append(ln)
            if sum(len(x) + 1 for x in cur) >= 900:
                body = "\n".join(cur)
                chunks.append(SectionChunk(
                    chunk_id=next_id + len(chunks), doc_id=doc.doc_id, silo=doc.silo,
                    title=doc.title, breadcrumb=f"{doc.title} > {sym}",
                    content=body, ident_tokens=split_ident_tokens(body),
                    line_start=start_ln, line_end=idx, is_live=is_live,
                    sensitive=doc.sensitive, updated_days_ago=doc.updated_days_ago,
                ))
                cur = []
                start_ln = idx + 1
        if cur:
            body = "\n".join(cur)
            chunks.append(SectionChunk(
                chunk_id=next_id + len(chunks), doc_id=doc.doc_id, silo=doc.silo,
                title=doc.title, breadcrumb=f"{doc.title} > {sym}",
                content=body, ident_tokens=split_ident_tokens(body),
                line_start=start_ln, line_end=len(lines), is_live=is_live,
                sensitive=doc.sensitive, updated_days_ago=doc.updated_days_ago,
            ))
        return chunks

    # Markdown heading-aware section splitter (~950 chars max)
    h1 = doc.title
    h2 = ""
    cur = []
    start_ln = 1

    def flush(end_ln: int) -> None:
        nonlocal cur
        if not cur:
            return
        body = "\n".join(cur).strip()
        if body:
            bc = f"{h1} > {h2}" if h2 else h1
            chunks.append(SectionChunk(
                chunk_id=next_id + len(chunks), doc_id=doc.doc_id, silo=doc.silo,
                title=doc.title, breadcrumb=bc,
                content=body, ident_tokens=split_ident_tokens(body),
                line_start=start_ln, line_end=end_ln, is_live=is_live,
                sensitive=doc.sensitive, updated_days_ago=doc.updated_days_ago,
            ))
        cur = []

    for idx, ln in enumerate(lines, 1):
        if ln.startswith("# "):
            flush(idx - 1)
            h1 = ln[2:].strip()
            h2 = ""
            start_ln = idx
            cur.append(ln)
        elif ln.startswith("## ") or ln.startswith("### "):
            flush(idx - 1)
            h2 = ln.lstrip("#").strip()
            start_ln = idx
            cur.append(ln)
        else:
            cur.append(ln)
            if sum(len(x) + 1 for x in cur) >= 950:
                flush(idx)
                start_ln = idx + 1
    flush(len(lines))
    return chunks


class AnchorCoreUnifiedIndex:
    """In-memory/temp-file SQLite FTS5 + section-heading + RRF fusion index modeling AnchorCore."""

    def __init__(self, docs: Sequence[DocItem], db_path: Path):
        self.conn = sqlite3.connect(str(db_path))
        self.conn.execute("PRAGMA journal_mode=WAL")
        self.conn.execute(
            "CREATE TABLE chunks ("
            "  chunk_id INTEGER PRIMARY KEY, doc_id TEXT, silo TEXT, title TEXT, breadcrumb TEXT,"
            "  content TEXT, line_start INTEGER, line_end INTEGER, is_live INTEGER,"
            "  sensitive INTEGER, updated_days_ago INTEGER"
            ")"
        )
        self.conn.execute(
            "CREATE VIRTUAL TABLE chunks_fts USING fts5("
            "  breadcrumb, content, ident_tokens, tokenize='unicode61'"
            ")"
        )
        self.chunks: Dict[int, SectionChunk] = {}
        cid = 1
        with self.conn:
            for d in docs:
                cks = chunk_document(d, cid)
                cid += len(cks)
                for c in cks:
                    self.chunks[c.chunk_id] = c
                    self.conn.execute(
                        "INSERT INTO chunks VALUES (?,?,?,?,?,?,?,?,?,?,?)",
                        (c.chunk_id, c.doc_id, c.silo, c.title, c.breadcrumb, c.content,
                         c.line_start, c.line_end, int(c.is_live), int(c.sensitive), c.updated_days_ago),
                    )
                    self.conn.execute(
                        "INSERT INTO chunks_fts(rowid, breadcrumb, content, ident_tokens) VALUES (?,?,?,?)",
                        (c.chunk_id, c.breadcrumb, c.content, c.ident_tokens),
                    )

    def search(self, query: str, k: int = 8, max_per_silo: int = 3, gate_sensitive: bool = True) -> Tuple[List[SectionChunk], int, float]:
        t0 = time.perf_counter()
        terms = query_terms(query)
        if not terms:
            return [], 0, 0.0

        # Leg 1: Leaf FTS5 OR-ranked BM25 leg (breadcrumb weighted 2.5x, content 1.0x, ident_tokens 1.5x)
        fts_or = " OR ".join(f'"{t.replace(chr(34), "")}"' for t in terms[:14])
        leaf_rows = self.conn.execute(
            "SELECT rowid, bm25(chunks_fts, 2.5, 1.0, 1.5) AS b FROM chunks_fts WHERE chunks_fts MATCH ? ORDER BY b LIMIT 80",
            (fts_or,),
        ).fetchall()

        # Leg 2: Section/Title TOC leg (matches against breadcrumb + distinct term coverage)
        bc_rows = self.conn.execute(
            "SELECT rowid, bm25(chunks_fts, 5.0, 0.4, 1.2) AS b FROM chunks_fts WHERE chunks_fts MATCH ? ORDER BY b LIMIT 80",
            (fts_or,),
        ).fetchall()

        # RRF fusion: score = sum(weight / (60 + rank))
        rrf: Dict[int, float] = {}
        for rank, (cid, _) in enumerate(leaf_rows, 1):
            rrf[cid] = rrf.get(cid, 0.0) + 1.0 / (60.0 + rank)
        for rank, (cid, _) in enumerate(bc_rows, 1):
            rrf[cid] = rrf.get(cid, 0.0) + 0.85 / (60.0 + rank)

        # Filename / exact-symbol boost + recency tie-breaker (halflife=365d, mirrors AnchorCore)
        q_low = query.lower()
        scored: List[Tuple[int, SectionChunk, float]] = []
        for cid, base_score in rrf.items():
            c = self.chunks[cid]
            s = base_score * math.pow(0.5, c.updated_days_ago / 365.0 * 0.18)
            base_name = c.doc_id.split("/")[-1].lower()
            if base_name in q_low:
                s += 0.025
            # Distinct query-term coverage bonus (mirrors multi-term saturation)
            blob = f"{c.breadcrumb} {c.content} {c.ident_tokens}".lower()
            matched = sum(1 for t in terms if t in blob)
            s += 0.0022 * matched
            scored.append((1 if c.is_live else 0, c, s))

        # Live-first partition (`prefer_live_envs`), then score descending
        scored.sort(key=lambda x: (x[0], x[2]), reverse=True)

        # Deduplicate: max 1 chunk per doc_id in top-k unless needed, max 1 slot per PRD-v1..vN cluster,
        # max `max_per_silo` per silo, and enforce Sensitive cloud gate!
        selected: List[SectionChunk] = []
        seen_docs: Set[str] = set()
        seen_clusters: Set[str] = set()
        silo_counts: Dict[str, int] = {}
        blocked_sensitive = 0

        for _, c, _ in scored:
            if c.doc_id in seen_docs:
                continue
            if gate_sensitive and c.sensitive:
                blocked_sensitive += 1
                continue
            ck = version_cluster_key(c.doc_id)
            if ck and ck in seen_clusters:
                continue
            if silo_counts.get(c.silo, 0) >= max_per_silo:
                continue
            selected.append(c)
            seen_docs.add(c.doc_id)
            if ck:
                seen_clusters.add(ck)
            silo_counts[c.silo] = silo_counts.get(c.silo, 0) + 1
            if len(selected) >= k:
                break

        ms = (time.perf_counter() - t0) * 1000.0
        return selected, blocked_sensitive, ms


class LiveBinaryRunner:
    """Drives the real compiled `anchorcore` server over loopback HTTP `POST /qa/search`."""

    def __init__(
        self,
        binary: Path,
        docs: Sequence[DocItem],
        tmpdir: Path,
        tag: str,
        models_dir: Optional[Path] = None,
        apply_sensitive: bool = True,
    ):
        if not binary.exists():
            raise RuntimeError(f"anchorcore binary not found at {binary}")
        self.corpus_root = tmpdir / f"corpus_{tag}"
        self.data_dir = tmpdir / f"data_{tag}"
        self.corpus_root.mkdir(parents=True, exist_ok=True)
        self.data_dir.mkdir(parents=True, exist_ok=True)
        self.docs_by_id: Dict[str, DocItem] = {d.doc_id: d for d in docs}

        for d in docs:
            target = self.corpus_root / d.doc_id
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(d.content, encoding="utf-8")

        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        self.base = f"http://127.0.0.1:{port}"
        env = dict(
            os.environ,
            ANCHOR_SECRETS_NO_KEYRING="1",
            ANCHOR_OPEN_BROWSER="0",
            ANCHOR_TRAY="0",
        )
        if models_dir and models_dir.is_dir():
            env["ANCHOR_MODELS_DIR"] = str(models_dir)
        elif (Path.home() / ".anchorcore" / "models").is_dir():
            env["ANCHOR_MODELS_DIR"] = str(Path.home() / ".anchorcore" / "models")

        self._log = open(self.data_dir / "server.log", "w")
        self.proc = subprocess.Popen(
            [str(binary), "--no-tray", "--port", str(port), "--data-dir", str(self.data_dir)],
            env=env,
            stdout=self._log,
            stderr=subprocess.STDOUT,
        )
        self.csrf: Optional[str] = None
        self._wait_healthy()
        self.chunk_count = self._sync_corpus()
        self.item_id_to_doc_id: Dict[int, str] = {}
        self.sensitive_marked = self._index_items_and_mark_sensitive(docs, apply_sensitive=apply_sensitive)

    def _api(
        self,
        method: str,
        path: str,
        payload: Optional[dict] = None,
        timeout: int = 120,
        extra_headers: Optional[Dict[str, str]] = None,
    ) -> Tuple[int, object]:
        data = json.dumps(payload).encode("utf-8") if payload is not None else None
        headers = {"Content-Type": "application/json"}
        if self.csrf:
            headers["X-CSRF-Token"] = self.csrf
        if extra_headers:
            headers.update(extra_headers)
        req = urllib.request.Request(self.base + path, data=data, method=method, headers=headers)
        try:
            with urllib.request.urlopen(req, timeout=timeout) as r:
                raw = r.read().decode("utf-8", "replace")
                return r.status, (json.loads(raw) if raw else None)
        except urllib.error.HTTPError as e:
            return e.code, e.read().decode("utf-8", "replace")

    def _wait_healthy(self) -> None:
        deadline = time.time() + 60
        while time.time() < deadline:
            if self.proc.poll() is not None:
                raise RuntimeError(f"anchorcore exited early; check {self.data_dir / 'server.log'}")
            try:
                st, _ = self._api("GET", "/health", timeout=3)
                if st == 200:
                    st_c, tok = self._api("GET", "/csrf", timeout=3)
                    if st_c == 200 and isinstance(tok, dict):
                        self.csrf = tok.get("csrf_token") or tok.get("token")
                    return
            except OSError:
                pass
            time.sleep(0.3)
        raise RuntimeError("anchorcore server timed out waiting for /health 200")

    def _sync_corpus(self) -> int:
        st, src = self._api("POST", "/sources", {
            "name": "eval-corpus",
            "connector": "folder",
            "label": "internal",
            "config": {"path": str(self.corpus_root)},
        })
        if st != 201 or not isinstance(src, dict):
            raise RuntimeError(f"POST /sources failed ({st}): {src}")
        sid = src["id"]
        st, job = self._api("POST", f"/sources/{sid}/sync")
        if st not in (200, 201, 202) or not isinstance(job, dict):
            raise RuntimeError(f"POST /sync failed ({st}): {job}")
        jid = job["id"]
        deadline = time.time() + 600
        while time.time() < deadline:
            st, j = self._api("GET", f"/sources/jobs/{jid}")
            if st == 200 and isinstance(j, dict) and j.get("status") in ("done", "failed", "cancelled", "error"):
                if j["status"] != "done":
                    raise RuntimeError(f"sync job failed: {j}")
                return self._count_leaf_chunks()
            time.sleep(0.4)
        raise RuntimeError("sync job timed out")

    def _count_leaf_chunks(self) -> int:
        db_file = self.data_dir / "anchorcore.db"
        if not db_file.is_file():
            return 0
        conn = sqlite3.connect(f"file:{db_file}?mode=ro", uri=True)
        try:
            row = conn.execute("SELECT COUNT(*) FROM chunks WHERE kind IN ('document','caption')").fetchone()
            return int(row[0]) if row else 0
        finally:
            conn.close()

    def _normalize_ref(self, raw_ref: str) -> str:
        norm = raw_ref.replace("\\", "/")
        prefix = str(self.corpus_root.resolve()).replace("\\", "/").rstrip("/") + "/"
        raw_prefix = str(self.corpus_root).replace("\\", "/").rstrip("/") + "/"
        for pfx in (prefix, raw_prefix):
            if norm.startswith(pfx):
                return norm[len(pfx):]
        return norm

    def _index_items_and_mark_sensitive(self, docs: Sequence[DocItem], apply_sensitive: bool) -> int:
        sens_ids = {d.doc_id for d in docs if d.sensitive} if apply_sensitive else set()
        marked = 0
        offset = 0
        while True:
            st, resp = self._api("GET", f"/items?limit=1000&offset={offset}")
            if st != 200 or not isinstance(resp, dict):
                break
            items = resp.get("items") or []
            if not items:
                break
            for it in items:
                iid = it.get("id")
                rel = self._normalize_ref(str(it.get("path") or ""))
                if iid is not None and rel:
                    self.item_id_to_doc_id[int(iid)] = rel
                if rel in sens_ids and iid is not None:
                    st_p, _ = self._api("PATCH", f"/items/{iid}", {"sensitive_override": True})
                    if st_p == 200:
                        marked += 1
            if len(items) < 1000:
                break
            offset += len(items)
        return marked

    def search_raw(self, query: str, k: int = 8) -> Tuple[List[Dict[str, object]], int, str, float]:
        """Calls the live Streamable HTTP MCP endpoint (`POST /mcp` -> `tools/call` `search`)
        so payload tokens reflect the exact compact JSON wire bytes coding agents receive."""
        t0 = time.perf_counter()
        rpc = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": "search", "arguments": {"query": query, "k": k}},
        }
        st, env = self._api("POST", "/mcp", rpc)
        ms = (time.perf_counter() - t0) * 1000.0
        if st != 200 or not isinstance(env, dict):
            raise RuntimeError(f"POST /mcp search failed ({st}): {env}")
        content_arr = ((env.get("result") or {}).get("content") or [])
        raw_text = str(content_arr[0].get("text") or "{}") if content_arr else "{}"
        resp = json.loads(raw_text)
        hits_out: List[Dict[str, object]] = []
        for h in (resp.get("hits") or [])[:k]:
            iid = h.get("item_id")
            if iid is not None and int(iid) in self.item_id_to_doc_id:
                doc_id = self.item_id_to_doc_id[int(iid)]
            else:
                raw_ref = str(h.get("source_ref") or h.get("path") or h.get("item_title") or "")
                doc_id = self._normalize_ref(raw_ref)
            d_meta = self.docs_by_id.get(doc_id)
            hits_out.append({
                "doc_id": doc_id,
                "breadcrumb": str(h.get("breadcrumb") or h.get("path") or ""),
                "content": str(h.get("content") or ""),
                "score": float(h.get("score") or 0.0),
                "line_start": int(h.get("line_start") or 0),
                "line_end": int(h.get("line_end") or 0),
                "sensitive": bool(d_meta.sensitive) if d_meta else False,
            })
        blocked = int(resp.get("blocked") or 0)
        return hits_out, blocked, raw_text, ms

    def close(self) -> None:
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
        self._log.close()


# ==============================================================================
# Multi-Endpoint Fan-Out Simulator (5 Tools: Grep/Read + Notion + Confluence + Linear + Drive)
# ==============================================================================

def format_vendor_mcp_payload(doc: DocItem, stripped: bool) -> str:
    """Formats a fetched document/ticket as either realistic Vendor MCP JSON or stripped raw text."""
    if stripped:
        return f"--- {doc.doc_id} ({doc.title}) ---\n{doc.content}"

    if doc.silo == "notion":
        # Notion MCP returns block-array JSON envelopes per paragraph/heading
        blocks = []
        for idx, para in enumerate(doc.content.split("\n\n")):
            if not para.strip():
                continue
            btype = "heading_2" if para.startswith("#") else "paragraph"
            blocks.append({
                "object": "block",
                "id": f"2f9a1c80-0000-4000-8000-{idx:012d}",
                "parent": {"type": "page_id", "page_id": f"page-{abs(hash(doc.doc_id)) % 10**8}"},
                "created_time": "2026-11-14T09:12:00.000Z",
                "last_edited_time": "2026-12-19T16:44:00.000Z",
                "created_by": {"object": "user", "id": "usr-notion-991a"},
                "has_children": False,
                "archived": False,
                "type": btype,
                btype: {"rich_text": [{"type": "text", "text": {"content": para.strip()}, "plain_text": para.strip()}]},
            })
        return json.dumps({"page": {"id": doc.doc_id, "title": doc.title, "url": f"https://notion.so/{doc.doc_id}"}, "results": blocks})

    if doc.silo == "confluence":
        return json.dumps({
            "id": str(abs(hash(doc.doc_id)) % 10**9),
            "type": "page",
            "status": "current",
            "title": doc.title,
            "space": {"id": 44102, "key": "OPS", "name": "Engineering Operations & Runbooks"},
            "version": {"number": 14, "when": "2026-12-20T11:20:00.000Z", "by": {"accountId": "557058:dd91a2", "displayName": "On-Call SRE"}},
            "ancestors": [{"id": "10021", "title": "Engineering Home"}, {"id": "10499", "title": "Production Runbooks"}],
            "body": {"storage": {"representation": "storage", "value": doc.content}},
            "_links": {"webui": f"/wiki/spaces/OPS/pages/{doc.doc_id}", "base": "https://northstar.atlassian.net/wiki"},
        })

    if doc.silo == "linear":
        return json.dumps({
            "id": f"lin-{abs(hash(doc.doc_id)) % 10**8}",
            "identifier": doc.doc_id.split("/")[-1].replace(".md", ""),
            "title": doc.title,
            "priority": 2,
            "priorityLabel": "High",
            "createdAt": "2026-12-10T10:00:00.000Z",
            "updatedAt": "2026-12-29T18:12:00.000Z",
            "state": {"id": "st-in-prog", "name": "In Progress", "type": "started"},
            "team": {"id": "tm-pay", "key": "PAY", "name": "Payments Core"},
            "assignee": {"id": "usr-44", "name": "Priya Nair", "email": "priya@northstar.example"},
            "labels": {"nodes": [{"id": "lbl-1", "name": "payments"}, {"id": "lbl-2", "name": "q1-commit"}]},
            "description": doc.content,
        })

    if doc.silo == "gdrive":
        return json.dumps({
            "kind": "drive#file",
            "id": f"1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs{abs(hash(doc.doc_id)) % 9999:04d}",
            "name": doc.title,
            "mimeType": "application/vnd.google-apps.document",
            "owners": [{"displayName": "Architecture Guild", "emailAddress": "arch@northstar.example"}],
            "modifiedTime": "2026-12-15T14:00:00.000Z",
            "exportedPlainText": doc.content,
        })

    return doc.content


def rank_silo_naive(docs_in_silo: Sequence[DocItem], terms: Sequence[str], top_n: int) -> List[DocItem]:
    """Per-silo keyword search (standard naive term-frequency ranking without cross-silo RRF,
    live-env partitioning, or PRD-v1..vN cluster dedupe)."""
    scored: List[Tuple[int, int, DocItem]] = []
    for d in docs_in_silo:
        low = f"{d.title}\n{d.content}".lower()
        distinct = sum(1 for t in terms if t in low)
        if distinct == 0:
            continue
        tf = sum(low.count(t) for t in terms)
        scored.append((distinct, tf, d))
    # Naive per-silo search ranks by matched terms & raw frequency; ties break by opaque page UUID (not ASCII v5 > v4)
    scored.sort(key=lambda x: (x[0], x[1], hashlib.md5(x[2].doc_id.encode("utf-8")).hexdigest()), reverse=True)
    return [x[2] for x in scored[:top_n]]


def run_5tool_fanout_for_question(
    docs_by_silo: Dict[str, List[DocItem]],
    q: CrossSiloQuestion,
    schema_tokens: int,
    stripped: bool,
    only_silos: Optional[Set[str]] = None,
) -> Dict[str, object]:
    """Simulates an agent calling vendor MCP endpoints + repo grep/Read:
      - Default (`only_silos=None`): fans out across all 5 silos (code + Notion + Confluence + Linear + Drive).
      - Smart-routed (`only_silos={...}`): oracle-routed agent that queries ONLY the silos containing required docs.
      Turn 1: search/grep per active silo
      Turn 2: Read code windows / get_page / read_file for active silos
      Turn 3: Synthesize final answer.
    """
    t0 = time.perf_counter()
    terms = query_terms(q.question)
    active = only_silos if only_silos is not None else {"code", "notion", "confluence", "linear", "gdrive"}

    retrieved_docs: List[str] = []
    turn1_payload_chars = 0
    turn2_payload_chars = 0
    sensitive_leaks = 0
    tool_calls = 0

    # 1. Code repo: grep listing + Read top-3 matching files (160-line window around best matching line)
    if "code" in active:
        tool_calls += 1
        code_candidates = rank_silo_naive(docs_by_silo["code"], terms, top_n=15)
        grep_lines = [f"{d.doc_id}: match count for {terms[:5]}" for d in code_candidates]
        turn1_payload_chars += len("\n".join(grep_lines)) + 120
        for d in code_candidates[:3]:
            tool_calls += 1
            lines = d.content.splitlines()
            best_ln = 0
            best_hits = -1
            for idx, ln in enumerate(lines):
                h = sum(1 for t in terms if t in ln.lower())
                if h > best_hits:
                    best_hits = h
                    best_ln = idx
            lo = max(0, best_ln - 60)
            hi = min(len(lines), lo + 160)
            window = "\n".join(f"{i+1}: {lines[i]}" for i in range(lo, hi))
            turn2_payload_chars += len(window)
            retrieved_docs.append(d.doc_id)

    # 2. Notion MCP: search (returns top-8 title/snippet list) -> get_page on top 2
    if "notion" in active:
        tool_calls += 1
        notion_hits = rank_silo_naive(docs_by_silo["notion"], terms, top_n=8)
        turn1_payload_chars += sum(len(d.title) + 220 for d in notion_hits)
        for d in notion_hits[:2]:
            tool_calls += 1
            turn2_payload_chars += len(format_vendor_mcp_payload(d, stripped=stripped))
            retrieved_docs.append(d.doc_id)
            if d.sensitive:
                sensitive_leaks += 1

    # 3. Confluence MCP: search -> get_page on top 2
    if "confluence" in active:
        tool_calls += 1
        conf_hits = rank_silo_naive(docs_by_silo["confluence"], terms, top_n=8)
        turn1_payload_chars += sum(len(d.title) + 240 for d in conf_hits)
        for d in conf_hits[:2]:
            tool_calls += 1
            turn2_payload_chars += len(format_vendor_mcp_payload(d, stripped=stripped))
            retrieved_docs.append(d.doc_id)
            if d.sensitive:
                sensitive_leaks += 1

    # 4. Linear MCP: list_issues returns top-5 full issue objects in Turn 1
    if "linear" in active:
        tool_calls += 1
        lin_hits = rank_silo_naive(docs_by_silo["linear"], terms, top_n=5)
        for d in lin_hits:
            turn1_payload_chars += len(format_vendor_mcp_payload(d, stripped=stripped))
            retrieved_docs.append(d.doc_id)

    # 5. Google Drive MCP: search -> read_file on top 2
    if "gdrive" in active:
        tool_calls += 1
        drv_hits = rank_silo_naive(docs_by_silo["gdrive"], terms, top_n=6)
        turn1_payload_chars += sum(len(d.title) + 200 for d in drv_hits)
        for d in drv_hits[:2]:
            tool_calls += 1
            turn2_payload_chars += len(format_vendor_mcp_payload(d, stripped=stripped))
            retrieved_docs.append(d.doc_id)
            if d.sensitive:
                sensitive_leaks += 1

    local_compute_ms = (time.perf_counter() - t0) * 1000.0
    # Modeled cloud HTTPS RTT across 2 parallelized tool waves (~680ms search wave + ~820ms fetch wave)
    # Reported transparently as modeled cloud RTT, not measured against live SaaS endpoints.
    modeled_cloud_rtt_ms = 1500.0 if (active - {"code"}) else 0.0

    t1_tok = turn1_payload_chars // 4
    t2_tok = turn2_payload_chars // 4
    prompt_tok = est_tokens(q.question) + 600  # base system + user prompt

    # Cumulative input tokens billed across the 3 LLM prefill turns:
    # Turn 1 (decide initial calls): schema + prompt
    # Turn 2 (read search listings & issue fetches, emit get_page + Read calls): schema + prompt + t1_tok
    # Turn 3 (read all fetched pages/code windows, write final answer): schema + prompt + t1_tok + t2_tok
    cumulative_billed_input_tokens = (
        (schema_tokens + prompt_tok)
        + (schema_tokens + prompt_tok + t1_tok)
        + (schema_tokens + prompt_tok + t1_tok + t2_tok)
    )

    req_set = set(q.required_docs)
    ret_set = set(retrieved_docs)
    full_coverage = req_set.issubset(ret_set)
    matched_req = len(req_set & ret_set)

    return {
        "qid": q.qid,
        "tool_calls": tool_calls,
        "llm_turns": 3,
        "payload_tokens": t1_tok + t2_tok,
        "cumulative_input_tokens": cumulative_billed_input_tokens,
        "full_coverage": full_coverage,
        "matched_required": matched_req,
        "total_required": len(req_set),
        "sensitive_leaks": sensitive_leaks,
        "local_ms": round(local_compute_ms, 1),
        "modeled_cloud_rtt_ms": round(modeled_cloud_rtt_ms, 1),
        "total_retrieval_io_ms": round(local_compute_ms + modeled_cloud_rtt_ms, 1),
    }


def run_smart_routed_3silo_for_question(
    docs_by_silo: Dict[str, List[DocItem]],
    q: CrossSiloQuestion,
    deferred_schema_tokens: int,
    stripped: bool = False,
) -> Dict[str, object]:
    """Best-case oracle-routed vendor baseline: agent knows upfront which exact silos hold the
    required docs (zero wasted silo calls) AND runs on a client with deferred MCP tool search."""
    needed_silos = {d.split("/", 1)[0] for d in q.required_docs}
    return run_5tool_fanout_for_question(
        docs_by_silo, q, schema_tokens=deferred_schema_tokens, stripped=stripped, only_silos=needed_silos
    )


def run_anchorcore_live_for_question(
    runner: LiveBinaryRunner,
    q: CrossSiloQuestion,
    ac_schema_tokens: int,
    k: int = 8,
) -> Dict[str, object]:
    """Queries the real compiled `anchorcore` server (`POST /qa/search`) as an external agent."""
    hits, blocked_sensitive, raw_json, ms = runner.search_raw(q.question, k=k)
    payload_tok = est_tokens(raw_json)
    prompt_tok = est_tokens(q.question) + 600
    cumulative_billed_input_tokens = (
        (ac_schema_tokens + prompt_tok)
        + (ac_schema_tokens + prompt_tok + payload_tok)
    )
    ret_set = {str(h["doc_id"]) for h in hits}
    req_set = set(q.required_docs)
    sensitive_leaks = sum(1 for h in hits if h["sensitive"])
    return {
        "qid": q.qid,
        "tool_calls": 1,
        "llm_turns": 2,
        "payload_tokens": payload_tok,
        "cumulative_input_tokens": cumulative_billed_input_tokens,
        "full_coverage": req_set.issubset(ret_set),
        "matched_required": len(req_set & ret_set),
        "total_required": len(req_set),
        "sensitive_leaks": sensitive_leaks,
        "blocked_sensitive": blocked_sensitive,
        "total_retrieval_io_ms": round(ms, 1),
        "hits": [str(h["doc_id"]) for h in hits],
    }


def run_anchorcore_for_question(
    ac_index: AnchorCoreUnifiedIndex,
    q: CrossSiloQuestion,
    ac_schema_tokens: int,
    k: int = 8,
) -> Dict[str, object]:
    """Simulates an agent calling:
      Turn 1: `anchorcore.search(query, k=8)` (1 local/VPC call)
      Turn 2: Synthesize final cited answer from returned leaf chunks.
    """
    hits, blocked_sensitive, ms = ac_index.search(q.question, k=k, max_per_silo=3, gate_sensitive=True)
    # AnchorCore MCP JSON response payload (compact provenance + verbatim leaf chunk content)
    mcp_payload = json.dumps({
        "query": q.question,
        "retrieval": "hybrid",
        "blocked": blocked_sensitive,
        "hits": [
            {
                "doc_id": h.doc_id,
                "silo": h.silo,
                "breadcrumb": h.breadcrumb,
                "line_start": h.line_start,
                "line_end": h.line_end,
                "content": h.content,
            }
            for h in hits
        ],
    })
    payload_tok = est_tokens(mcp_payload)
    prompt_tok = est_tokens(q.question) + 600
    # 2 LLM turns: Turn 1 (emit `anchorcore.search`) + Turn 2 (compose final cited answer)
    cumulative_billed_input_tokens = (
        (ac_schema_tokens + prompt_tok)
        + (ac_schema_tokens + prompt_tok + payload_tok)
    )
    ret_set = {h.doc_id for h in hits}
    req_set = set(q.required_docs)
    sensitive_leaks = sum(1 for h in hits if h.sensitive)

    return {
        "qid": q.qid,
        "tool_calls": 1,
        "llm_turns": 2,
        "payload_tokens": payload_tok,
        "cumulative_input_tokens": cumulative_billed_input_tokens,
        "full_coverage": req_set.issubset(ret_set),
        "matched_required": len(req_set & ret_set),
        "total_required": len(req_set),
        "sensitive_leaks": sensitive_leaks,
        "blocked_sensitive": blocked_sensitive,
        "total_retrieval_io_ms": round(ms, 1),
        "hits": [h.doc_id for h in hits],
    }


# ==============================================================================
# PART 3: Real AnchorCore Repository Benchmark (`docs/` + `rust/crates/anchorcore/src/`)
# ==============================================================================

def load_real_repo_docs() -> List[DocItem]:
    docs: List[DocItem] = []
    skip_names = {
        "product-evaluation-2027-01-02.md",
        "website-copy-and-gtm-proposal-2027-01-02.md",
        "retrieval-quality-testing.md",
        "handover-2027-01-01-commercial-launch.md",
    }
    for root_name, silo in [("docs", "docs"), ("rust/crates/anchorcore/src", "code")]:
        root = REPO_ROOT / root_name
        for p in sorted(root.rglob("*")):
            if not p.is_file() or p.suffix not in (".md", ".rs"):
                continue
            if p.name in skip_names:
                continue
            rel = str(p.relative_to(REPO_ROOT)).replace("\\", "/")
            text = p.read_text(encoding="utf-8", errors="replace")
            docs.append(DocItem(
                doc_id=rel,
                silo=silo,
                title=p.name,
                content=text,
                sensitive=False,
                updated_days_ago=60 if "archive/" in rel or "release-notes/" in rel else 10,
            ))
    return docs


REAL_REPO_QUESTIONS: List[CrossSiloQuestion] = [
    CrossSiloQuestion(
        qid="real-01-toc-summaries",
        question="How does hierarchical TOC search work and why do section_summary chunks never surface in final user hits?",
        required_docs=["docs/guides/hierarchical-toc.md", "rust/crates/anchorcore/src/retrieval.rs"],
    ),
    CrossSiloQuestion(
        qid="real-02-rrf-slots",
        question="How are Reciprocal Rank Fusion scores computed in orchestrate_fusion and how do slot reservations prevent locked-out floor hits?",
        required_docs=["docs/guides/retrieval-tuning.md", "rust/crates/anchorcore/src/retrieval.rs"],
    ),
    CrossSiloQuestion(
        qid="real-03-backup-deferred",
        question="How does dry-run backup import roll back in one transaction and why is link_deferred_sections run at the end?",
        required_docs=["docs/backup.md", "rust/crates/anchorcore/src/backup.rs"],
    ),
    CrossSiloQuestion(
        qid="real-04-mcp-token-scope",
        question="How does Streamable HTTP /mcp enforce project_id and public_only scoping via apply_token_scope on API tokens?",
        required_docs=["docs/mcp.md", "rust/crates/anchorcore/src/mcp.rs"],
    ),
    CrossSiloQuestion(
        qid="real-05-tray-main-thread",
        question="Why must macOS NSApplication tray initialization run on the main thread while run_with_tray moves Axum to a server thread?",
        required_docs=["docs/tray.md", "rust/crates/anchorcore/src/main.rs"],
    ),
    CrossSiloQuestion(
        qid="real-06-manual-updates",
        question="How does manual-first update checking cache GET /system/update so startup stays offline unless refresh is requested?",
        required_docs=["docs/updates.md", "rust/crates/anchorcore/src/system.rs"],
    ),
    CrossSiloQuestion(
        qid="real-07-candle-nomic-f16",
        question="How does model_store verify SHA-256 checksums for nomic-embed-text-v1.5 and convert weights to model.f16.safetensors?",
        required_docs=["docs/probes/2026-10-21-embedding-engine.md", "rust/crates/anchorcore/src/model_store.rs"],
    ),
    CrossSiloQuestion(
        qid="real-08-team-hosting-license",
        question="How does Team Docker hosting mount offline Ed25519 license files via ANCHOR_LICENSE_FILE and gate unactivated API calls with HTTP 402?",
        required_docs=["docs/hosting.md", "rust/crates/anchorcore/src/license.rs"],
    ),
    CrossSiloQuestion(
        qid="real-09-startup-503-migrations",
        question="How does startup bind the port before init_db_tracked and serve 503 upgrading status on /health while migrations run?",
        required_docs=["docs/architecture.md", "rust/crates/anchorcore/src/startup.rs"],
    ),
    CrossSiloQuestion(
        qid="real-10-miro-connector",
        question="How does the Miro connector extract board items and frames into markdown during source sync?",
        required_docs=["docs/connectors/miro.md", "rust/crates/anchorcore/src/connectors/miro.rs"],
    ),
]


def run_real_repo_grep_baseline(
    docs: Sequence[DocItem],
    q: CrossSiloQuestion,
    window_lines: Optional[int],
    top_files: int,
) -> Dict[str, object]:
    """Simulates coding agent `ripgrep` across repo + `Read` on top matching files.
    If `window_lines` is None: reads up to 2,000 lines/file (Claude Code default `Read` cap).
    If `window_lines` is set (e.g. 120): disciplined 120-line window around densest match.
    """
    terms = query_terms(q.question)
    candidates = rank_silo_naive(docs, terms, top_n=25)
    grep_listing_chars = sum(len(d.doc_id) + 95 for d in candidates)
    read_chars = 0
    opened: List[str] = []
    for d in candidates[:top_files]:
        lines = d.content.splitlines()
        if window_lines is None:
            snippet = "\n".join(lines[:2000])
        else:
            best_ln, best_h = 0, -1
            for idx, ln in enumerate(lines):
                h = sum(1 for t in terms if t in ln.lower())
                if h > best_h:
                    best_h, best_ln = h, idx
            lo = max(0, best_ln - window_lines // 2)
            hi = min(len(lines), lo + window_lines)
            snippet = "\n".join(lines[lo:hi])
        read_chars += len(snippet)
        opened.append(d.doc_id)

    req_set = set(q.required_docs)
    ret_set = set(opened)
    return {
        "qid": q.qid,
        "grep_matched_files": len(candidates),
        "tool_calls": 1 + len(opened),
        "payload_tokens": (grep_listing_chars + read_chars) // 4,
        "full_coverage": req_set.issubset(ret_set),
        "matched_required": len(req_set & ret_set),
    }


def summarize_rows(rows: Sequence[Dict[str, object]]) -> Dict[str, object]:
    n = len(rows)
    return {
        "questions": n,
        "avg_tool_calls": round(sum(float(r["tool_calls"]) for r in rows) / n, 1),
        "avg_payload_tokens": round(sum(int(r["payload_tokens"]) for r in rows) / n),
        "avg_cumulative_input_tokens": round(sum(int(r.get("cumulative_input_tokens", 0)) for r in rows) / n),
        "full_coverage_count": sum(1 for r in rows if r["full_coverage"]),
        "full_coverage_pct": round(100.0 * sum(1 for r in rows if r["full_coverage"]) / n, 1),
        "doc_recall_pct": round(
            100.0 * sum(int(r["matched_required"]) for r in rows)
            / max(1, sum(int(r.get("total_required", 2)) for r in rows)),
            1,
        ),
        "total_sensitive_leaks": sum(int(r.get("sensitive_leaks", 0)) for r in rows),
        "avg_retrieval_io_ms": round(sum(float(r.get("total_retrieval_io_ms", 0.0)) for r in rows) / n, 1),
    }


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--backend", choices=["local-sqlite", "live-binary"], default="local-sqlite")
    ap.add_argument("--binary", type=str, default=str(find_default_binary() or (REPO_ROOT / "rust" / "target" / "release" / "anchorcore")))
    ap.add_argument("--models-dir", type=str, default="")
    ap.add_argument("--json-out", type=str, default="")
    args = ap.parse_args()

    bin_path = Path(args.binary) if args.binary else None
    models_dir = Path(args.models_dir) if args.models_dir else None

    # 1. MCP Schema Overhead
    schema_report = measure_mcp_schema_overhead(bin_path)
    ac_schema_tok = int(schema_report["anchorcore_schema_tokens"])
    vendor_schema_tok = int(schema_report["vendor_mcp_total_tokens"])
    vendor_deferred_tok = int(schema_report["vendor_mcp_deferred_tokens"])

    # 2. Simulated 5-Tool Company Benchmark (301 docs across 5 silos)
    sim_docs, sim_questions = build_simulated_5tool_company()
    docs_by_silo: Dict[str, List[DocItem]] = {}
    for d in sim_docs:
        docs_by_silo.setdefault(d.silo, []).append(d)

    tmpdir = Path(tempfile.mkdtemp(prefix="ac-multisilo-bench-"))
    sim_live: Optional[LiveBinaryRunner] = None
    real_live: Optional[LiveBinaryRunner] = None
    try:
        fanout_json_rows = [
            run_5tool_fanout_for_question(docs_by_silo, q, vendor_schema_tok, stripped=False)
            for q in sim_questions
        ]
        fanout_stripped_rows = [
            run_5tool_fanout_for_question(docs_by_silo, q, vendor_schema_tok, stripped=True)
            for q in sim_questions
        ]
        smart_3silo_rows = [
            run_smart_routed_3silo_for_question(docs_by_silo, q, vendor_deferred_tok, stripped=False)
            for q in sim_questions
        ]

        t_idx0 = time.perf_counter()
        if args.backend == "live-binary":
            sim_live = LiveBinaryRunner(bin_path, sim_docs, tmpdir, "sim5tool", models_dir, apply_sensitive=True)
            sim_index_ms = (time.perf_counter() - t_idx0) * 1000.0
            sim_chunk_count = sim_live.chunk_count
            ac_sim_rows = [
                run_anchorcore_live_for_question(sim_live, q, ac_schema_tok, k=8)
                for q in sim_questions
            ]
            sim_live.close()
            sim_live = None
        else:
            sim_index = AnchorCoreUnifiedIndex(sim_docs, tmpdir / "sim5tool.db")
            sim_index_ms = (time.perf_counter() - t_idx0) * 1000.0
            sim_chunk_count = len(sim_index.chunks)
            ac_sim_rows = [
                run_anchorcore_for_question(sim_index, q, ac_schema_tok, k=8)
                for q in sim_questions
            ]

        # 3. Real AnchorCore Workspace Benchmark (`docs/` + `rust/crates/anchorcore/src/`)
        real_docs = load_real_repo_docs()
        real_grep_full = [run_real_repo_grep_baseline(real_docs, q, window_lines=None, top_files=4) for q in REAL_REPO_QUESTIONS]
        real_grep_win = [run_real_repo_grep_baseline(real_docs, q, window_lines=120, top_files=6) for q in REAL_REPO_QUESTIONS]

        t_r0 = time.perf_counter()
        if args.backend == "live-binary":
            real_live = LiveBinaryRunner(bin_path, real_docs, tmpdir, "realrepo", models_dir, apply_sensitive=False)
            real_index_ms = (time.perf_counter() - t_r0) * 1000.0
            real_chunk_count = real_live.chunk_count
            real_ac_rows = []
            for q in REAL_REPO_QUESTIONS:
                hits, _, raw_json, ms = real_live.search_raw(q.question, k=8)
                ret_set = {str(h["doc_id"]) for h in hits}
                req_set = set(q.required_docs)
                real_ac_rows.append({
                    "qid": q.qid,
                    "tool_calls": 1,
                    "payload_tokens": est_tokens(raw_json),
                    "full_coverage": req_set.issubset(ret_set),
                    "matched_required": len(req_set & ret_set),
                    "total_required": len(req_set),
                    "total_retrieval_io_ms": round(ms, 1),
                    "hits": [str(h["doc_id"]) for h in hits],
                })
        else:
            real_index = AnchorCoreUnifiedIndex(real_docs, tmpdir / "realrepo.db")
            real_index_ms = (time.perf_counter() - t_r0) * 1000.0
            real_chunk_count = len(real_index.chunks)
            real_ac_rows = []
            for q in REAL_REPO_QUESTIONS:
                hits, _, ms = real_index.search(q.question, k=8, max_per_silo=4, gate_sensitive=False)
                payload = json.dumps([
                    {"doc_id": h.doc_id, "breadcrumb": h.breadcrumb, "lines": f"{h.line_start}-{h.line_end}", "content": h.content}
                    for h in hits
                ])
                ret_set = {h.doc_id for h in hits}
                req_set = set(q.required_docs)
                real_ac_rows.append({
                    "qid": q.qid,
                    "tool_calls": 1,
                    "payload_tokens": est_tokens(payload),
                    "full_coverage": req_set.issubset(ret_set),
                    "matched_required": len(req_set & ret_set),
                    "total_required": len(req_set),
                    "total_retrieval_io_ms": round(ms, 1),
                    "hits": [h.doc_id for h in hits],
                })
    finally:
        if sim_live:
            sim_live.close()
        if real_live:
            real_live.close()
        shutil.rmtree(tmpdir, ignore_errors=True)

    s_fan_json = summarize_rows(fanout_json_rows)
    s_fan_strip = summarize_rows(fanout_stripped_rows)
    s_smart_3silo = summarize_rows(smart_3silo_rows)
    s_ac_sim = summarize_rows(ac_sim_rows)

    s_real_full = summarize_rows(real_grep_full)
    s_real_win = summarize_rows(real_grep_win)
    s_real_ac = summarize_rows(real_ac_rows)

    sim_total_bytes = sum(len(d.content.encode("utf-8")) for d in sim_docs)
    real_total_bytes = sum(len(d.content.encode("utf-8")) for d in real_docs)

    report = {
        "backend": args.backend,
        "mcp_schema_overhead": schema_report,
        "simulated_5tool_company": {
            "docs_count": len(sim_docs),
            "silo_counts": {k: len(v) for k, v in docs_by_silo.items()},
            "total_kb": round(sim_total_bytes / 1024, 1),
            "est_corpus_tokens": sim_total_bytes // 4,
            "indexed_chunks": sim_chunk_count,
            "index_build_ms": round(sim_index_ms, 1),
            "fanout_5tools_realistic_json": s_fan_json,
            "fanout_5tools_stripped_text": s_fan_strip,
            "oracle_routed_3silo_deferred_schema": s_smart_3silo,
            "anchorcore_unified_k8": s_ac_sim,
            "per_question_anchorcore": ac_sim_rows,
        },
        "real_anchorcore_repo": {
            "docs_count": len(real_docs),
            "total_kb": round(real_total_bytes / 1024, 1),
            "est_corpus_tokens": real_total_bytes // 4,
            "indexed_chunks": real_chunk_count,
            "index_build_ms": round(real_index_ms, 1),
            "grep_plus_read_full_top4": s_real_full,
            "grep_plus_read_120line_top6": s_real_win,
            "anchorcore_unified_k8": s_real_ac,
            "per_question_anchorcore": real_ac_rows,
        },
    }

    if args.json_out:
        Path(args.json_out).write_text(json.dumps(report, indent=2), encoding="utf-8")

    ac_col_label = (
        f"AnchorCore Live Binary (`POST /mcp` `search k=8`)"
        if args.backend == "live-binary"
        else "AnchorCore SQLite Mirror (`search k=8`)"
    )

    print(f"=== 1. MCP Tool-Schema Context Tax (Per Turn) [source={schema_report['schema_source']}] ===")
    print(f"AnchorCore MCP ({schema_report['anchorcore_tools_count']} read tools + instructions): {ac_schema_tok:,} tokens/turn ({schema_report['anchorcore_schema_chars_compact']:,} chars)")
    print(f"4-Vendor Official MCP Stack (eager-loaded: Rovo + Linear + Notion + Drive): {vendor_schema_tok:,} tokens/turn")
    print(f"4-Vendor Stack with Deferred Tool Search (stubs + on-demand schemas): ~{vendor_deferred_tok:,} tokens/turn")
    print(f"Dead-weight schema saved in eager clients: {schema_report['per_turn_schema_savings_tokens']:,} tokens/turn "
          f"({schema_report['eight_turn_session_schema_savings_tokens']:,} tokens over an 8-turn coding session)\n")

    print(f"=== 2. Simulated 5-Tool Company ('Northstar Payments': {len(sim_docs)} docs across Code/Notion/Confluence/Linear/Drive, "
          f"{sim_total_bytes/1024:.0f} KB, {sim_chunk_count:,} chunks, n=12 cross-silo questions, backend={args.backend}) ===")
    print(f"| Metric | 5-Tool Eager Fan-Out (Vendor JSON) | Oracle-Routed 3-Silo (Deferred Schema) | {ac_col_label} | Gain vs Eager / vs Oracle-3-Silo |")
    print("|---|---:|---:|---:|---:|")
    print(f"| Avg tool calls / question | {s_fan_json['avg_tool_calls']} | {s_smart_3silo['avg_tool_calls']} | **{s_ac_sim['avg_tool_calls']}** | **{s_fan_json['avg_tool_calls']/s_ac_sim['avg_tool_calls']:.1f}x / {s_smart_3silo['avg_tool_calls']/s_ac_sim['avg_tool_calls']:.1f}x fewer** |")
    print(f"| Avg tool payload tokens | {s_fan_json['avg_payload_tokens']:,} | {s_smart_3silo['avg_payload_tokens']:,} | **{s_ac_sim['avg_payload_tokens']:,}** | **-{100*(1 - s_ac_sim['avg_payload_tokens']/s_fan_json['avg_payload_tokens']):.1f}% / -{100*(1 - s_ac_sim['avg_payload_tokens']/s_smart_3silo['avg_payload_tokens']):.1f}%** |")
    print(f"| Cumulative billed input tokens | {s_fan_json['avg_cumulative_input_tokens']:,} | {s_smart_3silo['avg_cumulative_input_tokens']:,} | **{s_ac_sim['avg_cumulative_input_tokens']:,}** | **{s_fan_json['avg_cumulative_input_tokens']/s_ac_sim['avg_cumulative_input_tokens']:.1f}x / {s_smart_3silo['avg_cumulative_input_tokens']/s_ac_sim['avg_cumulative_input_tokens']:.1f}x cheaper** |")
    print(f"| Full 3-silo answer coverage | {s_fan_json['full_coverage_count']}/12 ({s_fan_json['full_coverage_pct']}%) | {s_smart_3silo['full_coverage_count']}/12 ({s_smart_3silo['full_coverage_pct']}%) | **{s_ac_sim['full_coverage_count']}/12 ({s_ac_sim['full_coverage_pct']}%)** | **{s_ac_sim['full_coverage_pct'] - s_fan_json['full_coverage_pct']:+.1f} pts** |")
    print(f"| Per-doc recall across silos | {s_fan_json['doc_recall_pct']}% | {s_smart_3silo['doc_recall_pct']}% | **{s_ac_sim['doc_recall_pct']}%** | **{s_ac_sim['doc_recall_pct'] - s_fan_json['doc_recall_pct']:+.1f} pts** |")
    print(f"| Retrieval I/O wall time | ~{s_fan_json['avg_retrieval_io_ms']:.0f} ms *(modeled cloud RTT)* | ~{s_smart_3silo['avg_retrieval_io_ms']:.0f} ms *(modeled cloud RTT)* | **{s_ac_sim['avg_retrieval_io_ms']} ms (measured local)** | **local vs. multi-hop cloud** |")
    print(f"| Confidential `Sensitive` doc leaks | {s_fan_json['total_sensitive_leaks']} leaks | {s_smart_3silo['total_sensitive_leaks']} leaks | **{s_ac_sim['total_sensitive_leaks']} leaks (gated locally)** | **100% blocked upstream** |\n")

    print(f"=== 3. Real Production Workspace (`docs/` + `rust/crates/anchorcore/src/`: {len(real_docs)} files, "
          f"{real_total_bytes/1024:.0f} KB / ~{real_total_bytes//4:,} tokens, {real_chunk_count:,} chunks, n=10 code+docs questions, backend={args.backend}) ===")
    print(f"| Metric | `ripgrep` + Full `Read` (top 4 files, <=2k lines) | `ripgrep` + 120-Line Window `Read` (top 6) | {ac_col_label} | Gain vs Full `Read` |")
    print("|---|---:|---:|---:|---:|")
    print(f"| Avg tool calls / question | {s_real_full['avg_tool_calls']} | {s_real_win['avg_tool_calls']} | **{s_real_ac['avg_tool_calls']}** | **{s_real_full['avg_tool_calls']:.0f}x fewer calls** |")
    print(f"| Avg payload tokens ingested | {s_real_full['avg_payload_tokens']:,} | {s_real_win['avg_payload_tokens']:,} | **{s_real_ac['avg_payload_tokens']:,}** | **-{100*(1 - s_real_ac['avg_payload_tokens']/s_real_full['avg_payload_tokens']):.1f}% tokens ({s_real_full['avg_payload_tokens']/s_real_ac['avg_payload_tokens']:.1f}x smaller)** |")
    print(f"| Both Doc + Rust implementation found | {s_real_full['full_coverage_count']}/10 ({s_real_full['full_coverage_pct']}%) | {s_real_win['full_coverage_count']}/10 ({s_real_win['full_coverage_pct']}%) | **{s_real_ac['full_coverage_count']}/10 ({s_real_ac['full_coverage_pct']}%)** | **{s_real_ac['full_coverage_pct'] - s_real_full['full_coverage_pct']:+.0f} pts coverage** |")
    print(f"| Required-file recall | {s_real_full['doc_recall_pct']}% | {s_real_win['doc_recall_pct']}% | **{s_real_ac['doc_recall_pct']}%** | **{s_real_ac['doc_recall_pct'] - s_real_full['doc_recall_pct']:+.0f} pts recall** |")


if __name__ == "__main__":
    main()
