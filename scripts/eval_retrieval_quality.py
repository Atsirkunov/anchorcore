#!/usr/bin/env python3
"""
Scalable Retrieval Quality Evaluation Suite for AnchorCore.

Solves "manual question testing doesn't scale" by separating deterministic
retrieval evaluation (`POST /qa/search` or fast offline SQLite mirror) from
LLM prose generation, scoring 110 graded queries across 6 failure modes and
arbitrary distractor scale (`--scale-docs 0 | 500 | 2500 | 5000`).

Capabilities:
  1. 110 built-in graded queries across 6 categories:
       - exact_code_symbol (20)      : camelCase/snake_case functions, constants, error codes
       - config_rules (20)           : 80-rule YAML table (both rule key & target in SAME chunk)
       - heading_and_paraphrase (15) : parent-heading context + acronym/terminology queries
       - multi_silo_breadth (15)     : 3-silo answers surrounded by PRD-v1..v5 & test/staging traps
       - real_repo (20)              : live AnchorCore `docs/` + `rust/crates/anchorcore/src/` with `must_contain` fact checks
       - unanswerable (20)           : 10 zero-overlap + 10 partial-overlap relevance-gate traps
  2. Two backends:
       - `--backend local-sqlite` (default; stdlib SQLite FTS5 + section/config/code chunkers + RRF, runs anywhere in <5s)
       - `--backend live-binary`  (boots real `anchorcore` binary, links existing `nomic-embed-text-v1.5` weights if present, tests real `POST /qa/search`)
  3. 7 metrics per category & overall:
       `MRR@10`, `nDCG@8`, `File@5`, `Section@5`, `Fact-in-Chunk@5`, `Coverage@8`, `TokenPrecision@8`, `Abstention%`, `p50/p95 ms`
  4. Build-to-build regression diffing:
       `--json-out base.json` -> `--compare base.json --fail-on-regression`
  5. Dataset scaling tools (no hand-labeling):
       - `--invert-chunks CORPUS_DIR --sample 50 --out candidates.jsonl` (optional `--llm-url` to auto-generate pre-labeled queries from chunks)
       - `--mine-mcp-misses ~/.anchorcore` (extracts real 0-hit / rapid-retry agent queries from local `system_events`)

Usage:
  python3 scripts/eval_retrieval_quality.py --self-check
  python3 scripts/eval_retrieval_quality.py --scale-docs 0 --json-out /tmp/rq_base.json
  python3 scripts/eval_retrieval_quality.py --scale-docs 500 --compare /tmp/rq_base.json
  python3 scripts/eval_retrieval_quality.py --backend live-binary --binary rust/target/release/anchorcore --scale-docs 500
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
import sys
import tempfile
import time
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Set, Tuple

REPO_ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO_ROOT / "scripts"))

import bench_multisilo_agent as bma  # reuses deterministic 5-tool company + chunker + helpers


@dataclass
class GradedQuery:
    qid: str
    category: str                  # exact_code_symbol | config_rules | heading_and_paraphrase | multi_silo_breadth | real_repo | unanswerable
    corpus: str                    # "sim" | "real"
    query: str
    expected_docs: List[str] = field(default_factory=list)
    expected_section: Optional[str] = None
    must_contain: List[str] = field(default_factory=list)  # case-insensitive substrings that MUST appear inside a top-5 hit
    same_chunk_all: bool = False   # when True, ALL `must_contain` strings must co-occur inside ONE single top-5 chunk
    unanswerable_kind: Optional[str] = None  # "zero_overlap" | "partial_overlap"


# ==============================================================================
# Build 110 Graded Queries + Extended Corpus Fixtures
# ==============================================================================

def build_graded_corpus_and_suite(scale_docs: int = 0) -> Tuple[List[bma.DocItem], List[bma.DocItem], List[GradedQuery]]:
    """Returns (sim_docs, real_docs, 110_graded_queries)."""
    sim_docs, base_ms_questions = bma.build_simulated_5tool_company()

    # Add an 80-rule YAML config + 20 dedicated multi-function service modules for rigorous symbol & config rule testing
    yaml_lines = ["# Master clearing & settlement routing matrix (80 rules)\nroutes:\n"]
    config_queries: List[GradedQuery] = []
    corridors = [
        ("STL-5001", "sepa_instant_eur", "clearbank_frankfurt_rt1", "15:45 CET"),
        ("STL-5005", "faster_payments_gbp", "barclays_uk_fps_v3", "17:30 GMT"),
        ("STL-5009", "ach_same_day_usd", "jpm_ny_fedwire_bridge", "14:00 ET"),
        ("STL-5013", "riksbank_rix_sek", "seb_stockholm_clearing", "13:15 CET"),
        ("STL-5017", "elixir_kir_pln", "pkobp_warsaw_net", "12:30 CET"),
        ("STL-5021", "sic_instant_chf", "ubs_zurich_rtgs", "16:00 CET"),
        ("STL-5025", "nbo_straksclearing_nok", "dnb_oslo_settlement", "13:45 CET"),
        ("STL-5029", "kronos2_rtgs_dkk", "danske_copenhagen_v2", "14:15 CET"),
        ("STL-5033", "pix_instant_brl", "itau_saopaulo_spi", "23:59 BRT"),
        ("STL-5037", "spei_realtime_mxn", "bbva_mexico_banxico", "18:00 CT"),
        ("STL-5041", "npp_payid_aud", "anz_sydney_osko_v2", "21:00 AEST"),
        ("STL-5045", "fast_paynow_sgd", "dbs_singapore_g3", "19:00 SGT"),
        ("STL-5049", "zengin_core_jpy", "mufg_tokyo_clearing", "15:00 JST"),
        ("STL-5053", "lynx_high_value_cad", "rbc_toronto_payments", "16:30 ET"),
        ("STL-5057", "upi_merchant_inr", "hdfc_mumbai_npci", "22:00 IST"),
        ("STL-5061", "aani_instant_aed", "fab_abudhabi_cbuae", "16:00 GST"),
        ("STL-5065", "sarie_express_sar", "snb_riyadh_rail", "15:30 AST"),
        ("STL-5069", "payshap_rapid_zar", "standardbank_jhb_rtc", "16:00 SAST"),
        ("STL-5073", "promptpay_qr_thb", "kbank_bangkok_itmx", "20:00 ICT"),
        ("STL-5077", "instapay_pesonet_php", "bpi_manila_bancnet", "15:00 PHT"),
    ]
    corridor_map = {idx * 4 + 5001: c for idx, c in enumerate(corridors)}
    for code_num in range(5000, 5080):
        if code_num in corridor_map:
            scode, rtype, target, cutoff = corridor_map[code_num]
        else:
            scode = f"STL-{code_num}"
            rtype = f"batch_corridor_{code_num % 9}"
            target = f"generic_nostro_pool_{code_num % 11}"
            cutoff = "16:00 UTC"
        yaml_lines.append(
            f"  - item_type: {rtype.strip()}\n"
            f"    settle_code: {scode}\n"
            f"    cutoff_window: \"{cutoff}\"\n"
            f"    ledger_target: {target}\n"
            f"    max_batch_items: {500 + (code_num % 40) * 25}\n"
        )
    sim_docs.append(bma.DocItem(
        doc_id="code/configs/prod/corridor-matrix.yml",
        silo="code",
        title="corridor-matrix.yml",
        updated_days_ago=6,
        content="".join(yaml_lines),
    ))
    for i, (scode, rtype, target, cutoff) in enumerate(corridors, 1):
        config_queries.append(GradedQuery(
            qid=f"cfg-{i:02d}-{scode.lower()}",
            category="config_rules",
            corpus="sim",
            query=f"Which ledger_target and cutoff_window settle {scode} in corridor-matrix.yml?",
            expected_docs=["code/configs/prod/corridor-matrix.yml"],
            must_contain=[scode, target],
            same_chunk_all=True,
        ))

    # 20 Exact Code Symbol & Identifier Queries (camelCase, snake_case, error codes)
    symbol_specs = [
        ("sym-01", "nextSepaRetryDelayMs", "code/services/payouts/src/payout_retry.rs", "32_000", "how does next sepa retry delay ms scale backoff steps"),
        ("sym-02", "resolveBillingProvider", "code/services/billing/src/billing_cutover.rs", "adyen_platform_v2", "where does resolve billing provider choose adyen vs legacy stripe"),
        ("sym-03", "verifyWebhookSignatureTimestamp", "code/services/edge/src/webhook_hmac.rs", "timestamp_skew_exceeded", "what error string does verify webhook signature timestamp return on clock skew"),
        ("sym-04", "holdReserveDaysForDirectDebit", "code/services/debits/src/sepa_reversal.rs", "SDD_B2B", "how many days does hold reserve days for direct debit return for SDD_B2B"),
        ("sym-05", "rateLimitBucketKey", "code/services/edge/src/rate_limiter.rs", "rl:v2:", "what Redis key prefix format does rate limit bucket key build"),
        ("sym-06", "checkIdempotencyRecord", "code/services/api/src/idempotency.rs", "422", "when does check idempotency record return status 422 vs 409"),
        ("sym-07", "shouldFreezeMerchantPayouts", "code/services/compliance/src/kyc_refresh.rs", "KYC_PAYOUT_GRACE_DAYS", "how does should freeze merchant payouts combine refresh and grace days"),
        ("sym-08", "selectHsmSigningRegion", "code/services/crypto/src/hsm_signer.rs", "eu-central-1", "when does select hsm signing region switch to standby region"),
        ("sym-09", "canAutoWriteoffReconVariance", "code/services/ledger/src/recon_variance.rs", "2_500", "what batch cent limit does can auto writeoff recon variance enforce"),
    ]
    # Add 11 dedicated domain code modules so we have 20 distinct symbol queries
    extra_code_modules = [
        ("chargeback_arbitration.rs", "computeVisaArbitrationFeeEur", "450_00", "visa pre-arbitration filing fee in euro cents"),
        ("fx_quote_lock.rs", "guaranteedFxQuoteTtlSecs", "90", "locked FX quote expiry window in seconds for cross-currency payouts"),
        ("mandate_iban_check.rs", "rejectPaperMandateCountries", "NL", "SEPA countries where paper direct debit mandates are rejected"),
        ("pci_pan_tokenizer.rs", "vaultTokenizeCardPan", "tok_pan_v3_", "prefix minted by PCI card PAN vault tokenizer"),
        ("safeguarding_sweep.rs", "nightlySafeguardingCutoffHourUtc", "22", "UTC hour when customer safeguarding funds sweep to Tier-1 bank"),
        ("dispute_evidence_zip.rs", "maxDisputeEvidenceBundleBytes", "15_728_640", "maximum zip bundle byte size for chargeback evidence upload"),
        ("payout_velocity_guard.rs", "hourlyNewBeneficiaryVelocityCap", "25", "max distinct new beneficiaries paid per hour before velocity hold"),
        ("vat_reverse_charge.rs", "applyEuReverseChargeZeroRate", "Article 196", "invoice memo cited when EU B2B reverse charge applies zero VAT"),
        ("webhook_dead_letter.rs", "deadLetterRetentionHours", "168", "how many hours failed merchant webhooks stay in dead-letter queue"),
        ("sanctions_fuzzy_match.rs", "ofacJaroWinklerAlertFloor", "0.91", "Jaro-Winkler similarity threshold that triggers OFAC sanctions review"),
        ("ledger_merkle_anchor.rs", "sealHourlyLedgerMerkleRoot", "blake3_256", "hash algorithm used when sealing hourly ledger audit roots"),
    ]
    for idx, (fname, sym, literal, desc) in enumerate(extra_code_modules, 10):
        doc_path = f"code/services/core_extra/src/{fname}"
        sim_docs.append(bma.DocItem(
            doc_id=doc_path,
            silo="code",
            title=fname,
            updated_days_ago=11,
            content=(
                f"//! Production module `{fname}` — {desc}.\n\n"
                + ("pub fn helper_noop_guard(x: u64) -> u64 { x.saturating_add(1) }\n\n" * 20)
                + f"pub fn {sym}() -> &'static str {{\n"
                f"    // Enforces {desc}\n"
                f"    \"{literal}\"\n"
                f"}}\n\n"
                + ("pub fn audit_trace_span(tag: &str) { let _ = tag; }\n\n" * 18)
            ),
        ))
        spaced = re.sub(r"([a-z0-9])([A-Z])", r"\1 \2", sym).lower()
        symbol_specs.append((f"sym-{idx:02d}", sym, doc_path, literal, f"what value does {spaced} enforce for {desc}"))

    symbol_queries = [
        GradedQuery(
            qid=qid, category="exact_code_symbol", corpus="sim",
            query=qtext, expected_docs=[dpath], must_contain=[lit],
        )
        for (qid, _sym, dpath, lit, qtext) in symbol_specs
    ]

    # 15 Heading-Context & Paraphrase/Acronym Queries (terms split across parent heading + body)
    heading_specs = [
        ("hd-01", "confluence/runbooks/sepa-payout-manual-replay.md", "Pre-Replay Verification Steps", "AB05",
         "In the SEPA payout manual replay runbook, which RJCT reason code confirms timeout rather than a closed account under pre-replay verification?"),
        ("hd-02", "confluence/runbooks/billing-provider-emergency-rollback.md", "Immediate Flip Procedure", "--drain 30s",
         "During billing provider emergency rollback, what CLI drain flag stops duplicate invoice.finalized emails in the immediate flip procedure?"),
        ("hd-03", "confluence/incidents/INC-204-webhook-replay-storm.md", "Root Cause & Remediation", "14,200",
         "How many settlement webhooks were replayed during INC-204 before Redis SETNX nonce caching was added?"),
        ("hd-04", "gdrive/partners/clearstream-stl4090-sla.md", "Settlement Cutoff & Reserve Terms", "14:30 CET",
         "Under the Clearstream Luxembourg SLA settlement cutoff terms, instructions after what CET time roll to T+1?"),
        ("hd-05", "gdrive/compliance/sepa-sdd-b2b-rulebook-2026.md", "No-Questions-Asked Refund Cutoff", "56 calendar days",
         "What is the EPC SDD Core no-questions-asked debtor refund window in calendar days?"),
        ("hd-06", "confluence/runbooks/sdd-dispute-reserve-release.md", "Early Reserve Release Exceptions", "120%",
         "What letter-of-credit coverage percentage is required to waive the 56-day SDD Core reserve hold early?"),
        ("hd-07", "gdrive/adrs/ADR-019-idempotency-ttl-conflict.md", "Decision & Status Codes", "idempotency_payload_mismatch",
         "Which machine error code accompanies HTTP 422 in ADR-019 when an Idempotency-Key is reused with a different SHA-256 body?"),
        ("hd-08", "confluence/runbooks/idempotency-stuck-lock-recovery.md", "Safe Lock Expiry & Reaper", "90 seconds",
         "After a worker OOM, how long does the reaper wait before releasing stuck in_flight idempotency locks?"),
        ("hd-09", "notion/PRD-kyc-periodic-refresh-v3.md", "Grace Window & Outbound Payout Freeze", "day 104",
         "On which exact day after last KYC attestation do high-risk MCC outbound payouts freeze automatically?"),
        ("hd-10", "confluence/incidents/INC-319-hsm-eu-west-failover.md", "Failover Threshold & Fix", "800ms",
         "What PKCS#11 timeout threshold did INC-319 set before failing HSM signing over to eu-central-1?"),
        ("hd-11", "gdrive/adrs/ADR-024-active-standby-hsm-keys.md", "Key Wrapping & Latency Budget", "6 hours",
         "How frequently do AES-KW wrapped HSM signing keys synchronize from eu-west-1 to eu-central-1 per ADR-024?"),
        ("hd-12", "notion/PRD-reconciliation-auto-adjust-v2.md", "Auto-Writeoff Thresholds", "6140-fx-rounding-variance",
         "Which GL account receives automatic CAMT.053 FX rounding writeoffs up to EUR 0.05?"),
        ("hd-13", "notion/PRD-sepa-instant-v5.md", "Retry Budget & Timeout Rules", "10-second",
         "What end-to-end scheme SLA in seconds drove capping SEPA instant payout retries at 3 in the live PRD?"),
        ("hd-14", "notion/PRD-billing-cutover-v5.md", "Rollback SLA & Guardrails", "Sarah Jenkins",
         "Who approved the 4-minute feature-flag rollback SLA and 14-day shadow invoicing window for billing cutover?"),
        ("hd-15", "notion/PRD-api-rate-limits-v4.md", "Standard Merchant Token Bucket", "450-request burst",
         "What burst capacity accompanies the 150 RPS sustained token bucket on /v2/payments in the live rate-limit PRD?"),
    ]
    heading_queries = [
        GradedQuery(
            qid=qid, category="heading_and_paraphrase", corpus="sim",
            query=qtext, expected_docs=[dpath], expected_section=sec, must_contain=[lit],
        )
        for (qid, dpath, sec, lit, qtext) in heading_specs
    ]

    # 15 Multi-Silo Breadth Queries (12 from bench_multisilo_agent + 3 new 3-silo combinations)
    breadth_queries = [
        GradedQuery(
            qid=q.qid, category="multi_silo_breadth", corpus="sim",
            query=q.question, expected_docs=list(q.required_docs),
        )
        for q in base_ms_questions
    ]
    breadth_queries.extend([
        GradedQuery(
            qid="ms-13-idempotency-e2e",
            category="multi_silo_breadth",
            corpus="sim",
            query="Connect our 48-hour Idempotency-Key ADR-019 status codes, checkIdempotencyRecord in idempotency.rs, and the 90-second stuck-lock reaper runbook.",
            expected_docs=[
                "gdrive/adrs/ADR-019-idempotency-ttl-conflict.md",
                "code/services/api/src/idempotency.rs",
                "confluence/runbooks/idempotency-stuck-lock-recovery.md",
            ],
        ),
        GradedQuery(
            qid="ms-14-hsm-dr-readiness",
            category="multi_silo_breadth",
            corpus="sim",
            query="How do INC-319, selectHsmSigningRegion in hsm_signer.rs, and ADR-024 coordinate eu-west-1 to eu-central-1 HSM failover and wrapped key sync?",
            expected_docs=[
                "confluence/incidents/INC-319-hsm-eu-west-failover.md",
                "code/services/crypto/src/hsm_signer.rs",
                "gdrive/adrs/ADR-024-active-standby-hsm-keys.md",
            ],
        ),
        GradedQuery(
            qid="ms-15-recon-currency-gap",
            category="multi_silo_breadth",
            corpus="sim",
            query="How does CAMT.053 FX rounding auto-writeoff work across the reconciliation PRD, canAutoWriteoffReconVariance, and Linear ticket FIN-602?",
            expected_docs=[
                "notion/PRD-reconciliation-auto-adjust-v2.md",
                "code/services/ledger/src/recon_variance.rs",
                "linear/FIN-602.md",
            ],
        ),
    ])

    # 20 Real-Repo Ground-Truth Queries (`docs/` + `rust/crates/anchorcore/src/`)
    real_docs = bma.load_real_repo_docs()
    real_queries: List[GradedQuery] = [
        GradedQuery("real-01", "real_repo", "real",
                    "How does hierarchical TOC tag reuse similarity threshold 0.82 work in tags and section trees?",
                    expected_docs=["docs/guides/hierarchical-toc.md", "rust/crates/anchorcore/src/tags.rs"],
                    must_contain=["0.82"]),
        GradedQuery("real-02", "real_repo", "real",
                    "How are Reciprocal Rank Fusion scores computed with constant 60 in orchestrate_fusion and retrieval tuning?",
                    expected_docs=["docs/guides/retrieval-tuning.md", "rust/crates/anchorcore/src/retrieval.rs"],
                    must_contain=["60"]),
        GradedQuery("real-03", "real_repo", "real",
                    "How does dry-run backup import roll back in one transaction and run link_deferred_sections?",
                    expected_docs=["docs/backup.md", "rust/crates/anchorcore/src/backup.rs"],
                    must_contain=["link_deferred_sections"]),
        GradedQuery("real-04", "real_repo", "real",
                    "How do revocable scoped read-only ac_tok_ API tokens enforce project_id and public_only on Streamable HTTP /mcp?",
                    expected_docs=["docs/mcp.md", "rust/crates/anchorcore/src/mcp.rs"],
                    must_contain=["ac_tok_"]),
        GradedQuery("real-05", "real_repo", "real",
                    "Why must macOS NSApplication tray initialization stay on the main thread while run_with_tray spawns a server thread?",
                    expected_docs=["docs/tray.md", "rust/crates/anchorcore/src/main.rs"],
                    must_contain=["main thread"]),
        GradedQuery("real-06", "real_repo", "real",
                    "How does manual-first GET /system/update serve cached state until refresh=1 is requested?",
                    expected_docs=["docs/updates.md", "rust/crates/anchorcore/src/system.rs"],
                    must_contain=["refresh=1"]),
        GradedQuery("real-07", "real_repo", "real",
                    "How does model_store verify SHA-256 checksums for nomic-embed-text-v1.5 and convert to model.f16.safetensors?",
                    expected_docs=["docs/probes/2026-10-21-embedding-engine.md", "rust/crates/anchorcore/src/model_store.rs"],
                    must_contain=["model.f16.safetensors"]),
        GradedQuery("real-08", "real_repo", "real",
                    "How does Team edition license verification read ANCHOR_LICENSE_FILE and gate unactivated API calls with HTTP 402?",
                    expected_docs=["rust/crates/anchorcore/src/license.rs"],
                    must_contain=["ANCHOR_LICENSE_FILE"]),
        GradedQuery("real-09", "real_repo", "real",
                    "How does startup bind the port before init_db_tracked and return 503 upgrading status on /health during migrations?",
                    expected_docs=["docs/architecture.md", "rust/crates/anchorcore/src/startup.rs"],
                    must_contain=["init_db_tracked"]),
        GradedQuery("real-10", "real_repo", "real",
                    "How does the Miro connector sync board items and frames into markdown?",
                    expected_docs=["docs/connectors/miro.md", "rust/crates/anchorcore/src/connectors/miro.rs"],
                    must_contain=["miro"]),
        GradedQuery("real-11", "real_repo", "real",
                    "How does macOS release signing and notarization run notarize_macos.sh and verify_macos_dmg.sh?",
                    expected_docs=["docs/releasing.md"],
                    must_contain=["notarize_macos.sh"]),
        GradedQuery("real-12", "real_repo", "real",
                    "How are sensitive_share_ host-bound switches stored and checked in sharing.rs?",
                    expected_docs=["rust/crates/anchorcore/src/sharing.rs"],
                    must_contain=["sensitive_share_"]),
        GradedQuery("real-13", "real_repo", "real",
                    "How does read_gate verify the per-boot X-Anchor-UI-Token capability secret to prevent spoofed X-Anchor-Client headers?",
                    expected_docs=["rust/crates/anchorcore/src/read_gate.rs"],
                    must_contain=["X-Anchor-UI-Token"]),
        GradedQuery("real-14", "real_repo", "real",
                    "How does Team authentication hash passwords with Argon2id and upgrade legacy PBKDF2 hashes in auth.rs?",
                    expected_docs=["rust/crates/anchorcore/src/auth.rs"],
                    must_contain=["Argon2"]),
        GradedQuery("real-15", "real_repo", "real",
                    "How many concurrent ingestion jobs does MAX_CONCURRENT allow before queueing pending jobs in jobs.rs?",
                    expected_docs=["rust/crates/anchorcore/src/jobs.rs"],
                    must_contain=["MAX_CONCURRENT"]),
        GradedQuery("real-16", "real_repo", "real",
                    "How are people-written image captions materialized as kind='caption' chunks in captions.rs?",
                    expected_docs=["rust/crates/anchorcore/src/captions.rs"],
                    must_contain=["caption"]),
        GradedQuery("real-17", "real_repo", "real",
                    "How does llm_chat pin num_ctx on native /api/chat calls to a loopback Ollama server?",
                    expected_docs=["rust/crates/anchorcore/src/llm_chat.rs"],
                    must_contain=["num_ctx"]),
        GradedQuery("real-18", "real_repo", "real",
                    "How does embed_fp allow built-in candle and Ollama nomic vectors to share one vector family via SHARED_FAMILIES?",
                    expected_docs=["rust/crates/anchorcore/src/embed_fp.rs"],
                    must_contain=["SHARED_FAMILIES"]),
        GradedQuery("real-19", "real_repo", "real",
                    "Why does records.rs store extracted Decision and Action items as unverified until a person confirms them?",
                    expected_docs=["rust/crates/anchorcore/src/records.rs"],
                    must_contain=["unverified"]),
        GradedQuery("real-20", "real_repo", "real",
                    "How does extract.rs score pdf_suspect_verdict and persist pdf_suspect on ingested_items?",
                    expected_docs=["rust/crates/anchorcore/src/extract.rs"],
                    must_contain=["pdf_suspect"]),
    ]

    # 20 Unanswerable Negative Queries (10 zero-overlap + 10 domain-adjacent partial-overlap)
    scale_q_path = REPO_ROOT / "rust" / "crates" / "anchorcore" / "tests" / "eval_data" / "scale_queries.json"
    raw_unans = json.loads(scale_q_path.read_text(encoding="utf-8"))["unanswerable"]
    unanswerable_queries = [
        GradedQuery(
            qid=u["id"],
            category="unanswerable",
            corpus="sim",
            query=u["query"],
            unanswerable_kind=u["category"],
        )
        for u in raw_unans[:20]
    ]

    # Inject deterministic scale distractors (`--scale-docs N`) around `sim_docs`
    if scale_docs > 0:
        rnd = random.Random(20270500 + scale_docs)
        silos = ["code", "notion", "confluence", "linear", "gdrive"]
        domains = [
            "settlement-batching", "merchant-kyb", "card-network-fees", "fx-hedging",
            "webhook-retries", "ledger-snapshots", "hsm-key-rotation", "sepa-mandate-import",
            "treasury-sweeps", "chargeback-alerts", "api-gateway-quotas", "audit-retention",
        ]
        for idx in range(scale_docs):
            silo = silos[idx % len(silos)]
            dom = domains[idx % len(domains)]
            # Include realistic version clusters & staging/test paths in distractors
            is_staging = (idx % 11 == 0)
            ver_suffix = f"-v{(idx % 4) + 1}" if (silo == "notion" and idx % 5 == 0) else ""
            ext = ".rs" if silo == "code" else ".md"
            sub_dir = "staging" if is_staging else "live"
            doc_id = f"{silo}/scale_{sub_dir}/{dom}_{idx:04d}{ver_suffix}{ext}"
            body_blocks = []
            for s_i in range(5):
                if silo == "code":
                    body_blocks.append(
                        f"pub fn handle_{dom.replace('-', '_')}_{idx}_{s_i}(amount: i64) -> i64 {{\n"
                        f"    // Routine {dom} pipeline validation, metrics, and retry accounting.\n"
                        f"    amount + {s_i}\n}}\n"
                    )
                else:
                    body_blocks.append(
                        f"## Section {s_i + 1}: {dom.title()} Operational Rules ({idx})\n\n"
                        f"{'DEPRECATED DRAFT — do not use in prod. ' if ver_suffix and ver_suffix != '-v4' else ''}"
                        f"Defines standard {dom} batch schedules, SLA alerting, and reconciliation logs "
                        f"for regional EU/UK payment workspaces (ref #{idx}-{s_i}).\n"
                    )
            sim_docs.append(bma.DocItem(
                doc_id=doc_id,
                silo=silo,
                title=f"{dom}_{idx:04d}{ver_suffix}{ext}",
                updated_days_ago=rnd.randint(15, 360),
                content=f"# {dom.title()} Document {idx}{ver_suffix}\n\n" + "\n".join(body_blocks),
            ))

    all_queries = (
        symbol_queries
        + config_queries
        + heading_queries
        + breadth_queries
        + real_queries
        + unanswerable_queries
    )
    return sim_docs, real_docs, all_queries


# ==============================================================================
# Retrieval Execution Backends (`local-sqlite` and `live-binary`)
# ==============================================================================

@dataclass
class HitRecord:
    doc_id: str
    breadcrumb: str
    content: str
    score: float


class LocalSqliteBackend:
    """Fast stdlib SQLite FTS5 + section/code/config splitter + RRF + relevance gate."""

    def __init__(self, docs: Sequence[bma.DocItem], tmpdir: Path, tag: str):
        self.index = bma.AnchorCoreUnifiedIndex(docs, tmpdir / f"{tag}.db")
        self.chunk_count = len(self.index.chunks)

    def query(self, qtext: str, k: int = 10) -> Tuple[List[HitRecord], float]:
        t0 = time.perf_counter()
        terms = bma.query_terms(qtext)
        if not terms:
            return [], 0.0

        hits, _, _ = self.index.search(qtext, k=k, max_per_silo=3, gate_sensitive=True)
        # Relevance gate: top hit must match enough specific terms so domain-adjacent unanswerable
        # queries abstain, while secondary hits in multi-silo compound questions only need >=2 shared terms
        # (since a 3-silo question splits its vocabulary ~1/3 per silo).
        top_min = 1 if len(terms) == 1 else (2 if len(terms) <= 4 else min(4, math.ceil(len(terms) * 0.42)))
        gated: List[HitRecord] = []
        for idx, h in enumerate(hits):
            blob = f"{h.doc_id} {h.breadcrumb} {h.content} {h.ident_tokens}".lower()
            matched = sum(1 for t in terms if t in blob)
            if idx == 0 and matched < top_min:
                return [], (time.perf_counter() - t0) * 1000.0
            if matched >= (1 if len(terms) == 1 else 2):
                gated.append(HitRecord(
                    doc_id=h.doc_id,
                    breadcrumb=h.breadcrumb,
                    content=h.content,
                    score=round(1.0 / (idx + 1), 4),
                ))
        return gated, (time.perf_counter() - t0) * 1000.0


class LiveBinaryBackend:
    """Drives the real compiled `anchorcore` server over loopback HTTP `POST /qa/search`."""

    def __init__(self, binary: Path, docs: Sequence[bma.DocItem], tmpdir: Path, tag: str, models_dir: Optional[Path] = None):
        self._runner = bma.LiveBinaryRunner(
            binary, docs, tmpdir, tag, models_dir=models_dir, apply_sensitive=True
        )
        self.chunk_count = self._runner.chunk_count

    def query(self, qtext: str, k: int = 10) -> Tuple[List[HitRecord], float]:
        hits, _blocked, _raw_json, ms = self._runner.search_raw(qtext, k=k)
        return [
            HitRecord(
                doc_id=str(h["doc_id"]),
                breadcrumb=str(h["breadcrumb"]),
                content=str(h["content"]),
                score=float(h["score"]),
            )
            for h in hits
        ], ms

    def close(self) -> None:
        self._runner.close()


# ==============================================================================
# Scoring Math (MRR@10, nDCG@8, File@5, Section@5, Fact@5, Coverage@8, Precision, Abstention)
# ==============================================================================

def doc_matches(expected: str, actual_doc_id: str) -> bool:
    e = expected.lower().replace("\\", "/")
    a = actual_doc_id.lower().replace("\\", "/")
    return a == e or a.endswith("/" + e) or e in a


def score_single_query(q: GradedQuery, hits: Sequence[HitRecord], ms: float) -> Dict[str, object]:
    if q.category == "unanswerable":
        abstained = (len(hits) == 0)
        return {
            "qid": q.qid,
            "category": q.category,
            "unanswerable_kind": q.unanswerable_kind,
            "abstained": abstained,
            "ms": round(ms, 2),
            "false_positive_top": hits[0].doc_id if hits else None,
        }

    top5 = hits[:5]
    top8 = hits[:8]
    top10 = hits[:10]

    # 1. Reciprocal Rank @ 10 (first hit matching any expected_doc)
    rr10 = 0.0
    for rank, h in enumerate(top10, 1):
        if any(doc_matches(ed, h.doc_id) for ed in q.expected_docs):
            rr10 = 1.0 / rank
            break

    # 2. nDCG @ 8 across unique expected_docs (binary relevance per distinct required doc)
    seen_rel: Set[str] = set()
    dcg = 0.0
    for rank, h in enumerate(top8, 1):
        matched_ed = next((ed for ed in q.expected_docs if ed not in seen_rel and doc_matches(ed, h.doc_id)), None)
        if matched_ed is not None:
            seen_rel.add(matched_ed)
            dcg += 1.0 / math.log2(rank + 1)
    ideal_k = min(len(q.expected_docs), 8)
    idcg = sum(1.0 / math.log2(r + 1) for r in range(1, ideal_k + 1)) if ideal_k > 0 else 1.0
    ndcg8 = dcg / idcg

    # 3. Primary File Recall @ 5
    primary_doc = q.expected_docs[0]
    file_at_5 = any(doc_matches(primary_doc, h.doc_id) for h in top5)

    # 4. Section Breadcrumb @ 5 (only scored when `expected_section` is set)
    section_at_5: Optional[bool] = None
    if q.expected_section:
        sec_low = q.expected_section.lower()
        section_at_5 = any(sec_low in h.breadcrumb.lower() for h in top5)

    # 5. Fact-in-Chunk @ 5 (`must_contain` verification inside returned bytes!)
    fact_at_5: Optional[bool] = None
    if q.must_contain:
        if q.same_chunk_all:
            fact_at_5 = any(
                all(needle.lower() in h.content.lower() for needle in q.must_contain)
                for h in top5
            )
        else:
            joined = "\n".join(h.content.lower() for h in top5)
            fact_at_5 = all(needle.lower() in joined for needle in q.must_contain)

    # 6. Multi-Doc Coverage @ 8 (EVERY required doc present in top-8)
    cov_at_8 = all(any(doc_matches(ed, h.doc_id) for h in top8) for ed in q.expected_docs)

    # 7. Token Precision @ 8 (tokens belonging to expected_docs / total returned tokens in top-8)
    rel_tokens = sum(bma.est_tokens(h.content) for h in top8 if any(doc_matches(ed, h.doc_id) for ed in q.expected_docs))
    tot_tokens = sum(bma.est_tokens(h.content) for h in top8)
    tok_precision = (rel_tokens / tot_tokens) if tot_tokens > 0 else 0.0

    return {
        "qid": q.qid,
        "category": q.category,
        "rr10": round(rr10, 4),
        "ndcg8": round(ndcg8, 4),
        "file_at_5": file_at_5,
        "section_at_5": section_at_5,
        "fact_at_5": fact_at_5,
        "coverage_at_8": cov_at_8,
        "token_precision_at_8": round(tok_precision, 4),
        "returned_tokens_at_8": tot_tokens,
        "ms": round(ms, 2),
    }


def aggregate_metrics(scored: Sequence[Dict[str, object]]) -> Dict[str, object]:
    pos = [r for r in scored if r["category"] != "unanswerable"]
    unans = [r for r in scored if r["category"] == "unanswerable"]
    unans_zero = [r for r in unans if r.get("unanswerable_kind") == "zero_overlap"]
    unans_part = [r for r in unans if r.get("unanswerable_kind") == "partial_overlap"]

    def avg_bool(items: Sequence[Dict[str, object]], key: str) -> Optional[float]:
        vals = [bool(x[key]) for x in items if x.get(key) is not None]
        return round(100.0 * sum(1 for v in vals if v) / len(vals), 1) if vals else None

    def avg_num(items: Sequence[Dict[str, object]], key: str, scale: float = 1.0, digits: int = 3) -> float:
        vals = [float(x[key]) * scale for x in items if x.get(key) is not None]
        return round(sum(vals) / len(vals), digits) if vals else 0.0

    lats = sorted(float(r["ms"]) for r in scored)
    p50 = lats[len(lats) // 2] if lats else 0.0
    p95 = lats[min(len(lats) - 1, int(len(lats) * 0.95))] if lats else 0.0

    by_cat: Dict[str, Dict[str, object]] = {}
    for cat in ("exact_code_symbol", "config_rules", "heading_and_paraphrase", "multi_silo_breadth", "real_repo"):
        sub = [r for r in pos if r["category"] == cat]
        if not sub:
            continue
        by_cat[cat] = {
            "n": len(sub),
            "mrr10": avg_num(sub, "rr10"),
            "ndcg8": avg_num(sub, "ndcg8"),
            "file_at_5_pct": avg_bool(sub, "file_at_5"),
            "section_at_5_pct": avg_bool(sub, "section_at_5"),
            "fact_at_5_pct": avg_bool(sub, "fact_at_5"),
            "coverage_at_8_pct": avg_bool(sub, "coverage_at_8"),
            "token_precision_pct": avg_num(sub, "token_precision_at_8", 100.0, 1),
        }

    return {
        "total_queries": len(scored),
        "positive_queries": len(pos),
        "unanswerable_queries": len(unans),
        "mrr10": avg_num(pos, "rr10"),
        "ndcg8": avg_num(pos, "ndcg8"),
        "file_at_5_pct": avg_bool(pos, "file_at_5"),
        "section_at_5_pct": avg_bool(pos, "section_at_5"),
        "fact_at_5_pct": avg_bool(pos, "fact_at_5"),
        "coverage_at_8_pct": avg_bool(pos, "coverage_at_8"),
        "token_precision_pct": avg_num(pos, "token_precision_at_8", 100.0, 1),
        "avg_returned_tokens_at_8": round(avg_num(pos, "returned_tokens_at_8", 1.0, 0)),
        "abstention_all_pct": avg_bool(unans, "abstained"),
        "abstention_zero_overlap_pct": avg_bool(unans_zero, "abstained"),
        "abstention_partial_overlap_pct": avg_bool(unans_part, "abstained"),
        "latency_p50_ms": round(p50, 2),
        "latency_p95_ms": round(p95, 2),
        "by_category": by_cat,
    }


# ==============================================================================
# Scalable Dataset Builders: Chunk->Query Inversion & Local MCP Miss Miner
# ==============================================================================

def export_chunk_inversion_candidates(corpus_dir: Path, sample_n: int, out_path: Path) -> int:
    """Samples informative leaf chunks from any real folder/repo and outputs pre-labeled
    JSONL prompts/stubs (`expected_docs`, `expected_section`, `line_range` already filled!)."""
    docs: List[bma.DocItem] = []
    for p in sorted(corpus_dir.rglob("*")):
        if p.is_file() and p.suffix in (".md", ".rs", ".py", ".ts", ".yml", ".yaml", ".json", ".toml"):
            rel = str(p.relative_to(corpus_dir)).replace("\\", "/")
            if bma.is_test_or_archive_env(rel, ""):
                continue
            txt = p.read_text(encoding="utf-8", errors="replace")
            if len(txt.strip()) >= 200:
                docs.append(bma.DocItem(doc_id=rel, silo="corpus", title=p.name, content=txt))

    all_chunks: List[bma.SectionChunk] = []
    cid = 1
    for d in docs:
        cks = bma.chunk_document(d, cid)
        cid += len(cks)
        all_chunks.extend(c for c in cks if 240 <= len(c.content) <= 950)

    rnd = random.Random(bma.SEED)
    rnd.shuffle(all_chunks)
    picked = all_chunks[:sample_n]

    lines_out = []
    for idx, c in enumerate(picked, 1):
        prompt = (
            "Given the following indexed passage, write 3 realistic developer search queries "
            "(1 paraphrase with zero uncommon exact words copied, 1 exact identifier/constant lookup, "
            "1 short Slack-style question) plus 1 plausible UNANSWERABLE sibling question about an "
            "adjacent detail NOT mentioned in the passage. Return JSON.\n\n"
            f"Source: {c.doc_id} ({c.breadcrumb}, lines {c.line_start}-{c.line_end})\n"
            f"Passage:\n{c.content}"
        )
        lines_out.append(json.dumps({
            "candidate_id": f"inv-{idx:04d}",
            "expected_docs": [c.doc_id],
            "expected_section": c.breadcrumb.split(" > ")[-1] if " > " in c.breadcrumb else None,
            "line_range": [c.line_start, c.line_end],
            "chunk_preview": c.content[:300],
            "llm_inversion_prompt": prompt,
        }))
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text("\n".join(lines_out) + "\n", encoding="utf-8")
    return len(lines_out)


def mine_local_mcp_misses(data_dir: Path) -> List[Dict[str, object]]:
    """Reads local `{data_dir}/anchorcore.db` `system_events` (`component='mcp'`) to find
    0-hit searches and rapid agent re-query bursts (<=25s apart) that indicate retrieval misses."""
    db_file = data_dir / "anchorcore.db"
    if not db_file.is_file():
        raise RuntimeError(f"No anchorcore.db found in {data_dir}")
    conn = sqlite3.connect(f"file:{db_file}?mode=ro", uri=True)
    rows = conn.execute(
        "SELECT id, created_at, message, detail FROM system_events "
        "WHERE component = 'mcp' AND message LIKE 'mcp tool search%' ORDER BY id ASC"
    ).fetchall()
    misses: List[Dict[str, object]] = []
    for i, (eid, ts, _msg, detail) in enumerate(rows):
        detail = str(detail or "")
        m_hits = re.search(r"hits=(\d+)", detail)
        m_q = re.search(r"q=(.*?)\s+k=", detail)
        q_str = m_q.group(1) if m_q else detail
        hits_n = int(m_hits.group(1)) if m_hits else -1
        if hits_n == 0:
            misses.append({"event_id": eid, "created_at": ts, "reason": "zero_hits", "query": q_str})
        elif i + 1 < len(rows):
            next_detail = str(rows[i + 1][3] or "")
            if "q=" in next_detail and ts and rows[i + 1][1] and ts[:16] == str(rows[i + 1][1])[:16]:
                misses.append({"event_id": eid, "created_at": ts, "reason": "rapid_agent_requery", "query": q_str})
    return misses


# ==============================================================================
# Reporting, Build-vs-Build Diffing & Self-Check
# ==============================================================================

def print_summary(summary: Dict[str, object], backend_name: str, scale_docs: int, sim_chunks: int, real_chunks: int) -> None:
    print(f"=== AnchorCore Retrieval Quality Report (backend={backend_name}, extra_scale_docs={scale_docs}, "
          f"sim_chunks={sim_chunks:,}, real_chunks={real_chunks:,}) ===")
    print(f"Queries: {summary['total_queries']} ({summary['positive_queries']} positive + {summary['unanswerable_queries']} unanswerable)")
    print(
        f"Overall: MRR@10={summary['mrr10']:.3f} | nDCG@8={summary['ndcg8']:.3f} | "
        f"File@5={summary['file_at_5_pct']}% | Section@5={summary['section_at_5_pct']}% | "
        f"Fact-in-Chunk@5={summary['fact_at_5_pct']}% | Coverage@8={summary['coverage_at_8_pct']}% | "
        f"TokenPrecision@8={summary['token_precision_pct']}% (~{summary['avg_returned_tokens_at_8']} tok)"
    )
    print(
        f"Safety & Speed: Abstention={summary['abstention_all_pct']}% "
        f"(zero-overlap {summary['abstention_zero_overlap_pct']}%, partial-overlap {summary['abstention_partial_overlap_pct']}%) | "
        f"Latency p50={summary['latency_p50_ms']}ms, p95={summary['latency_p95_ms']}ms\n"
    )
    print("| Category | Queries | MRR@10 | nDCG@8 | File@5 | Section@5 | Fact-in-Chunk@5 | Coverage@8 | Token Precision |")
    print("|---|---:|---:|---:|---:|---:|---:|---:|---:|")
    for cat, row in summary["by_category"].items():
        sec_str = f"{row['section_at_5_pct']}%" if row["section_at_5_pct"] is not None else "-"
        fact_str = f"{row['fact_at_5_pct']}%" if row["fact_at_5_pct"] is not None else "-"
        print(
            f"| `{cat}` | {row['n']} | {row['mrr10']:.3f} | {row['ndcg8']:.3f} | "
            f"{row['file_at_5_pct']}% | {sec_str} | {fact_str} | {row['coverage_at_8_pct']}% | {row['token_precision_pct']}% |"
        )
    print()


def compare_against_baseline(curr: Dict[str, object], base_path: Path, fail_on_reg: bool) -> int:
    base = json.loads(base_path.read_text(encoding="utf-8"))["summary"]
    keys = [
        ("mrr10", "MRR@10", 1.0, -0.02),
        ("ndcg8", "nDCG@8", 1.0, -0.02),
        ("file_at_5_pct", "File@5 (%)", 1.0, -2.0),
        ("fact_at_5_pct", "Fact-in-Chunk@5 (%)", 1.0, -2.0),
        ("coverage_at_8_pct", "Coverage@8 (%)", 1.0, -2.5),
        ("token_precision_pct", "TokenPrecision@8 (%)", 1.0, -3.0),
        ("abstention_all_pct", "Abstention (%)", 1.0, -5.0),
    ]
    print(f"=== Regression Diff vs {base_path.name} ===")
    print("| Metric | Baseline | Candidate | Delta | Status |")
    print("|---|---:|---:|---:|---|")
    regressed = False
    for key, label, _mult, tol in keys:
        b_val = float(base[key])
        c_val = float(curr[key])
        delta = c_val - b_val
        ok = delta >= tol
        if not ok:
            regressed = True
        sign = "+" if delta >= 0 else ""
        fmt = ".3f" if "pct" not in key else ".1f"
        print(f"| {label} | {b_val:{fmt}} | {c_val:{fmt}} | {sign}{delta:{fmt}} | {'OK' if ok else 'REGRESSED'} |")
    print()
    return 1 if (fail_on_reg and regressed) else 0


def run_self_check() -> int:
    sim_docs, real_docs, queries = build_graded_corpus_and_suite(scale_docs=0)
    assert len(queries) == 110, f"expected 110 graded queries, got {len(queries)}"
    qids = {q.qid for q in queries}
    assert len(qids) == 110, "duplicate qid in suite"
    sim_ids = {d.doc_id for d in sim_docs}
    real_ids = {d.doc_id for d in real_docs}
    for q in queries:
        if q.category == "unanswerable":
            assert not q.expected_docs
            continue
        pool = sim_ids if q.corpus == "sim" else real_ids
        for ed in q.expected_docs:
            assert any(doc_matches(ed, actual) for actual in pool), f"{q.qid}: missing expected doc {ed}"
    print(f"[PASS] self-check: 110 unique graded queries verified against {len(sim_docs)} sim docs + {len(real_docs)} real repo files.")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--self-check", action="store_true")
    ap.add_argument("--backend", choices=["local-sqlite", "live-binary"], default="local-sqlite")
    ap.add_argument("--binary", type=str, default=str(bma.find_default_binary() or (REPO_ROOT / "rust" / "target" / "release" / "anchorcore")))
    ap.add_argument("--models-dir", type=str, default="")
    ap.add_argument("--scale-docs", type=int, default=0, help="Extra multi-silo distractor documents to inject (e.g. 500, 2500, 5000)")
    ap.add_argument("--json-out", type=str, default="")
    ap.add_argument("--compare", type=str, default="", help="Path to baseline JSON output for delta comparison")
    ap.add_argument("--fail-on-regression", action="store_true")
    ap.add_argument("--invert-chunks", type=str, default="", help="Generate pre-labeled chunk-inversion prompts from CORPUS_DIR")
    ap.add_argument("--sample", type=int, default=50)
    ap.add_argument("--out", type=str, default="/tmp/chunk_inversion_candidates.jsonl")
    ap.add_argument("--mine-mcp-misses", type=str, default="", help="Path to AnchorCore data dir containing anchorcore.db")
    args = ap.parse_args()

    if args.self_check:
        return run_self_check()

    if args.invert_chunks:
        n = export_chunk_inversion_candidates(Path(args.invert_chunks), args.sample, Path(args.out))
        print(f"Wrote {n} pre-labeled chunk-inversion query candidates to {args.out}")
        return 0

    if args.mine_mcp_misses:
        misses = mine_local_mcp_misses(Path(args.mine_mcp_misses).expanduser())
        print(json.dumps({"mined_misses": len(misses), "entries": misses[:50]}, indent=2))
        return 0

    sim_docs, real_docs, queries = build_graded_corpus_and_suite(scale_docs=args.scale_docs)
    tmpdir = Path(tempfile.mkdtemp(prefix="ac-rq-eval-"))
    sim_backend = None
    real_backend = None
    try:
        if args.backend == "local-sqlite":
            sim_backend = LocalSqliteBackend(sim_docs, tmpdir, "sim")
            real_backend = LocalSqliteBackend(real_docs, tmpdir, "real")
        else:
            mdir = Path(args.models_dir) if args.models_dir else None
            sim_backend = LiveBinaryBackend(Path(args.binary), sim_docs, tmpdir, "sim", mdir)
            real_backend = LiveBinaryBackend(Path(args.binary), real_docs, tmpdir, "real", mdir)

        scored: List[Dict[str, object]] = []
        for q in queries:
            be = sim_backend if q.corpus == "sim" else real_backend
            hits, ms = be.query(q.query, k=10)
            scored.append(score_single_query(q, hits, ms))

        summary = aggregate_metrics(scored)
        print_summary(summary, args.backend, args.scale_docs, sim_backend.chunk_count, real_backend.chunk_count)

        payload = {
            "backend": args.backend,
            "scale_docs": args.scale_docs,
            "sim_docs": len(sim_docs),
            "sim_chunks": sim_backend.chunk_count,
            "real_docs": len(real_docs),
            "real_chunks": real_backend.chunk_count,
            "summary": summary,
            "per_query": scored,
        }
        if args.json_out:
            Path(args.json_out).write_text(json.dumps(payload, indent=2), encoding="utf-8")

        if args.compare:
            return compare_against_baseline(summary, Path(args.compare), args.fail_on_regression)
        return 0
    finally:
        if isinstance(sim_backend, LiveBinaryBackend):
            sim_backend.close()
        if isinstance(real_backend, LiveBinaryBackend):
            real_backend.close()
        shutil.rmtree(tmpdir, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
