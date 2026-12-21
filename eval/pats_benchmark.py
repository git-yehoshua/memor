#!/usr/bin/env python3
"""Phase 1b retrieval benchmark over the adopted Bandai PATS vault.

Compares plain hybrid retrieval (FTS + vectors) against query-time edge
expansion variants on a labelled multi-hop / single-hop / unanswerable
question set. Expansion follows graph edges from the top-S seed notes of the
hybrid result and fills the remaining note budget with ranked neighbours;
nothing is written and the vault is opened read-only.

Usage (from repo root, with a release embed build):

  python eval/pats_benchmark.py --vault "C:\\Users\\Admin\\Documents\\Projects\\BANDAI PATS\\Bandai-Bnpi-Pats" \
      --memor-bin target/release/memor.exe --k 10 --seeds 5

Output: JSON at --out (default eval/pats-benchmark-results.json) + summary table.
Metrics: recall@k, MRR, full-coverage@k, top-1 hit, split by category.
`answer_support` and `false_context_rate` require a judge/labelled answer pass
and are not computed here; unanswerable questions report only raw hit counts.
"""

import argparse
import json
import os
import sqlite3
import subprocess
import sys
from collections import defaultdict

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEFAULT_QUESTIONS = os.path.join(ROOT, "eval", "pats-benchmark.questions.json")
DEFAULT_OUT = os.path.join(ROOT, "eval", "pats-benchmark-results.json")

VARIANTS = ["hybrid", "explicit_lexical", "citation", "semantic", "all"]
LAYER_GROUPS = {
    "explicit_lexical": {"explicit", "lexical"},
    "citation": {"citation"},
    "semantic": {"semantic"},
    "all": {"explicit", "lexical", "citation", "semantic"},
}


def load_vault(vault):
    db = os.path.join(vault, ".memor", "memor.db")
    if not os.path.isfile(db):
        raise SystemExit(f"no .memor/memor.db under {vault}")
    con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    notes = {p for (p,) in con.execute("SELECT path FROM notes WHERE deleted = 0")}
    edge_counts = defaultdict(int)
    adj = {g: defaultdict(list) for g in LAYER_GROUPS}
    rows = con.execute(
        "SELECT src_path, dst_path, layer, kind, weight, confidence "
        "FROM edges WHERE status != 'rejected'"
    ).fetchall()
    for src, dst, layer, kind, weight, conf in rows:
        edge_counts[layer] += 1
        if src not in notes or dst not in notes or src == dst:
            continue
        for group, layers in LAYER_GROUPS.items():
            if layer in layers:
                score = float(weight or 0.0) * float(conf or 1.0)
                adj[group][src].append((dst, score, layer, kind))
                adj[group][dst].append((src, score, layer, kind))
    for group in adj:
        for p in adj[group]:
            # Deterministic: best score first, then path.
            adj[group][p].sort(key=lambda x: (-x[1], x[0]))
    con.close()
    return notes, edge_counts, adj


def run_search(memor_bin, vault, question, k, mode):
    cmd = [
        memor_bin, "--vault", vault, "search", question,
        "--limit", str(k), "--mode", mode, "--per-note", "1",
    ]
    proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if proc.returncode != 0:
        raise RuntimeError((proc.stderr or proc.stdout or "search failed").strip())
    data = json.loads(proc.stdout or "[]")
    hits = data.get("hits", []) if isinstance(data, dict) else data
    out = []
    seen = set()
    for h in hits:
        p = h.get("path")
        if p and p not in seen:
            seen.add(p)
            out.append(p)
        if len(out) >= k:
            break
    return out


def expand(base, group, k, seeds, adj):
    if group == "hybrid":
        return base[:k]
    seeds_list = base[:seeds]
    out = list(seeds_list)
    seen = set(out)
    candidates = {}
    for rank, p in enumerate(seeds_list):
        for nb, score, _layer, _kind in adj.get(group, {}).get(p, []):
            if nb in seen:
                continue
            # Prefer neighbours of earlier seeds; best score wins.
            s = score / (1.0 + 0.15 * rank)
            if nb not in candidates or s > candidates[nb]:
                candidates[nb] = s
    for nb, _s in sorted(candidates.items(), key=lambda kv: (-kv[1], kv[0])):
        if len(out) >= k:
            break
        if nb not in seen:
            seen.add(nb)
            out.append(nb)
    # Fill any leftover budget with remaining base hits.
    for p in base:
        if len(out) >= k:
            break
        if p not in seen:
            seen.add(p)
            out.append(p)
    return out[:k]


def score_paths(paths, expected):
    hit_ranks = [i + 1 for i, p in enumerate(paths) if p in expected]
    found = len([p for p in expected if p in paths])
    recall = found / len(expected) if expected else 0.0
    mrr = 1.0 / hit_ranks[0] if hit_ranks else 0.0
    full = 1.0 if expected and all(p in paths for p in expected) else 0.0
    top1 = 1.0 if paths and paths[0] in expected else 0.0
    return recall, mrr, full, top1


def aggregate(rows):
    if not rows:
        return {"n": 0, "recall@k": 0.0, "mrr": 0.0, "full_coverage@k": 0.0, "top1_hit": 0.0}
    n = len(rows)
    return {
        "n": n,
        "recall@k": round(sum(r["recall"] for r in rows) / n, 4),
        "mrr": round(sum(r["mrr"] for r in rows) / n, 4),
        "full_coverage@k": round(sum(r["full"] for r in rows) / n, 4),
        "top1_hit": round(sum(r["top1"] for r in rows) / n, 4),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--vault", required=True)
    ap.add_argument("--questions", default=DEFAULT_QUESTIONS)
    ap.add_argument("--memor-bin", default=os.path.join(ROOT, "target", "release", "memor.exe"))
    ap.add_argument("--k", type=int, default=10)
    ap.add_argument("--seeds", type=int, default=5)
    ap.add_argument("--mode", default="hybrid")
    ap.add_argument("--out", default=DEFAULT_OUT)
    args = ap.parse_args()

    if not os.path.isfile(args.memor_bin):
        raise SystemExit(f"memor binary not found: {args.memor_bin}")
    with open(args.questions, encoding="utf-8") as f:
        questions = json.load(f)
    notes, edge_counts, adj = load_vault(args.vault)

    per_question = []
    errors = []
    for q in questions:
        qid = q["id"]
        category = q.get("category", "")
        expected = [p for p in q.get("expected_paths", []) if p]
        entry = {
            "id": qid,
            "category": category,
            "question": q["question"],
            "answerable": bool(q.get("answerable", True)),
            "expected_paths": expected,
            "base_paths": [],
            "variants": {},
            "missing_expected": [p for p in expected if p not in notes],
        }
        try:
            base = run_search(args.memor_bin, args.vault, q["question"], args.k, args.mode)
        except Exception as exc:  # noqa: BLE001 - report per-question failure
            entry["error"] = str(exc)
            errors.append({"id": qid, "error": str(exc)})
            per_question.append(entry)
            continue
        entry["base_paths"] = base
        if entry["answerable"] and expected:
            for variant in VARIANTS:
                paths = expand(base, variant, args.k, args.seeds, adj)
                recall, mrr, full, top1 = score_paths(paths, expected)
                entry["variants"][variant] = {
                    "paths": paths,
                    "recall": round(recall, 4),
                    "mrr": round(mrr, 4),
                    "full": full,
                    "top1": top1,
                }
        else:
            for variant in VARIANTS:
                paths = expand(base, variant, args.k, args.seeds, adj)
                entry["variants"][variant] = {"paths": paths, "hits": len(paths)}
        per_question.append(entry)

    results = {
        "vault": args.vault,
        "questions_file": args.questions,
        "k": args.k,
        "seeds": args.seeds,
        "search_mode": args.mode,
        "edge_counts": dict(sorted(edge_counts.items())),
        "scored_metrics": ["recall@k", "mrr", "full_coverage@k", "top1_hit"],
        "unscored_metrics": ["answer_support", "false_context_rate"],
        "unscored_note": "answer_support and false_context_rate require a judge/labelled answer pass; unanswerable rows report raw hit counts only.",
        "variants": {},
        "unanswerable": {},
        "per_question": per_question,
        "errors": errors,
    }

    for variant in VARIANTS:
        rows = [
            e["variants"][variant]
            for e in per_question
            if e.get("answerable") and e.get("expected_paths") and variant in e.get("variants", {})
        ]
        results["variants"][variant] = {
            "overall": aggregate(rows),
            "by_category": {
                cat: aggregate([
                    e["variants"][variant]
                    for e in per_question
                    if e.get("answerable") and e.get("category") == cat and variant in e.get("variants", {})
                ])
                for cat in sorted({e.get("category", "") for e in per_question if e.get("answerable")})
            },
        }
    unans = [e for e in per_question if not e.get("answerable")]
    for variant in VARIANTS:
        if not unans:
            results["unanswerable"][variant] = {"n": 0, "with_any_hit": 0, "mean_hits": 0.0}
            continue
        counts = [e["variants"].get(variant, {}).get("hits", 0) for e in unans]
        results["unanswerable"][variant] = {
            "n": len(unans),
            "with_any_hit": sum(1 for c in counts if c > 0),
            "mean_hits": round(sum(counts) / len(counts), 2),
        }

    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(results, f, indent=2)

    print(f"vault: {args.vault}")
    print(f"questions: {len(questions)}  k={args.k} seeds={args.seeds} mode={args.mode}  edges={dict(sorted(edge_counts.items()))}")
    print(f"errors: {len(errors)}")
    print()
    print(f"{'variant':16} {'overall R@k':>11} {'MRR':>6} {'full@k':>7} {'top1':>5}  {'multi-hop R@k':>13} {'full@k':>7}")
    for variant in VARIANTS:
        v = results["variants"][variant]
        o = v["overall"]
        mh = v["by_category"].get("multi-hop", {"recall@k": 0.0, "full_coverage@k": 0.0})
        print(
            f"{variant:16} {o['recall@k']:11.2f} {o['mrr']:6.2f} {o['full_coverage@k']:7.2f} "
            f"{o['top1_hit']:5.2f}  {mh['recall@k']:13.2f} {mh['full_coverage@k']:7.2f}"
        )
    print()
    print("unanswerable (raw only; no judge):")
    for variant in VARIANTS:
        u = results["unanswerable"][variant]
        print(f"  {variant:16} with_any_hit={u['with_any_hit']}/{u['n']} mean_hits={u['mean_hits']}")
    print(f"\nwrote {args.out}")


if __name__ == "__main__":
    main()
