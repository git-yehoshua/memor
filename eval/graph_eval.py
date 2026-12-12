#!/usr/bin/env python3
"""Graph-layer Step 3 harness: lexical-only baseline on the labelled pair set.

Usage (read-only; requires the vault's .memor/memor.db at schema 3):

  python eval/graph_eval.py --vault "C:\\Users\\Admin\\Documents\\Notes"
  python eval/graph_eval.py --vault <vault> --pairs eval/graph-pairs.json

Signals are non-semantic by design: explicit edges, title/alias mentions, and
5-gram Jaccard. This establishes the bar the semantic layer (Step 4) must beat
on the `related` vs `unrelated` pairs; `near-duplicate` is scored separately.
"""

import argparse
import json
import os
import re
import sqlite3
from collections import defaultdict


def norm(s):
    return " ".join(s.split()).lower()


def grams(text, k=5):
    words = re.findall(r"[a-z0-9]+", text.lower())
    return {tuple(words[i:i + k]) for i in range(len(words) - k + 1)}


def has_word(hay, needle):
    if not needle:
        return False
    needle = norm(needle)
    hay = hay.lower()
    start = 0
    while True:
        pos = hay.find(needle, start)
        if pos < 0:
            return False
        before = hay[pos - 1] if pos > 0 else ""
        end = pos + len(needle)
        after = hay[end] if end < len(hay) else ""
        if (not before or not before.isalnum()) and (not after or not after.isalnum()):
            return True
        start = pos + 1


def load(vault):
    db = os.path.join(vault, ".memor", "memor.db")
    conn = sqlite3.connect(db)
    notes = {path: title for path, title in conn.execute(
        "SELECT path, title FROM notes WHERE deleted = 0")}
    aliases = defaultdict(list)
    for path, alias in conn.execute(
            "SELECT n.path, a.alias FROM aliases a JOIN notes n ON n.id = a.note_id "
            "WHERE n.deleted = 0"):
        aliases[path].append(alias)
    explicit = set()
    for src, dst in conn.execute(
            "SELECT src_path, dst_path FROM edges "
            "WHERE layer = 'explicit' AND dst_note NOT LIKE 'ghost:%'"):
        if src in notes and dst in notes and src != dst:
            explicit.add(tuple(sorted((src, dst))))
    semantic = set()
    for src, dst, kind in conn.execute(
            "SELECT src_path, dst_path, kind FROM edges WHERE layer = 'semantic'"):
        if kind != "overlap" and src in notes and dst in notes and src != dst:
            semantic.add(tuple(sorted((src, dst))))
    texts = {}
    for path in notes:
        try:
            with open(os.path.join(vault, path), encoding="utf-8", errors="replace") as f:
                texts[path] = f.read()
        except OSError:
            pass
    return notes, aliases, explicit, semantic, texts


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--vault", required=True)
    ap.add_argument("--pairs", default=os.path.join(os.path.dirname(__file__), "graph-pairs.json"))
    args = ap.parse_args()

    with open(args.pairs, encoding="utf-8") as f:
        pairs = json.load(f)
    notes, aliases, explicit, semantic, texts = load(args.vault)
    jac = {p: grams(t) for p, t in texts.items()}

    def is_explicit(a, b):
        return tuple(sorted((a, b))) in explicit

    def is_semantic(a, b):
        return tuple(sorted((a, b))) in semantic

    def terms(path):
        out = [notes.get(path, "")]
        out += aliases.get(path, [])
        return [t for t in out if len(norm(t)) >= 8]

    def mentions(a, b):
        ta = texts.get(a, "").lower()
        tb = texts.get(b, "").lower()
        return any(has_word(ta, t) for t in terms(b)) or any(
            has_word(tb, t) for t in terms(a))

    def jaccard(a, b):
        A, B = jac.get(a), jac.get(b)
        if not A or not B:
            return 0.0
        return len(A & B) / len(A | B)

    rows = []
    for p in pairs:
        a, b, label = p["a"], p["b"], p["label"]
        rows.append({
            "a": a, "b": b, "label": label,
            "explicit": is_explicit(a, b),
            "mention": mentions(a, b),
            "semantic": is_semantic(a, b),
            "jaccard": round(jaccard(a, b), 3),
        })

    def metrics(pred):
        tp = fp = fn = 0
        for r in rows:
            if r["label"] not in ("related", "unrelated"):
                continue
            predicted = pred(r)
            actual = r["label"] == "related"
            if predicted and actual:
                tp += 1
            elif predicted and not actual:
                fp += 1
            elif not predicted and actual:
                fn += 1
        prec = tp / (tp + fp) if tp + fp else 0.0
        rec = tp / (tp + fn) if tp + fn else 0.0
        f1 = 2 * prec * rec / (prec + rec) if prec + rec else 0.0
        return prec, rec, f1, tp, fp, fn

    explicit_lexical = metrics(lambda r: r["explicit"] or r["mention"])
    lexical_only = metrics(lambda r: r["mention"])
    semantic_only = metrics(lambda r: r["semantic"])
    semantic_lexical = metrics(lambda r: r["semantic"] or r["mention"])

    print(f"pairs: {len(rows)}  "
          f"(related {sum(r['label'] == 'related' for r in rows)}, "
          f"unrelated {sum(r['label'] == 'unrelated' for r in rows)}, "
          f"near-duplicate {sum(r['label'] == 'near-duplicate' for r in rows)})")
    print()
    for name, m in (
        ("explicit+lexical", explicit_lexical),
        ("lexical-only", lexical_only),
        ("semantic-only", semantic_only),
        ("semantic+lexical", semantic_lexical),
    ):
        p, r, f1, tp, fp, fn = m
        print(f"{name:16} precision {p:.2f}  recall {r:.2f}  F1 {f1:.2f}  "
              f"(tp {tp}, fp {fp}, fn {fn})")

    near = [r for r in rows if r["label"] == "near-duplicate"]
    hits = sum(1 for r in near if r["jaccard"] >= 0.5)
    print(f"near-duplicate recall (Jaccard>=0.5): {hits}/{len(near)}")

    print()
    print("label           explicit mention semantic jaccard  pair")
    for r in rows:
        print(f"{r['label']:15} {str(r['explicit']):8} {str(r['mention']):7} "
              f"{str(r['semantic']):8} {r['jaccard']:7}  "
              f"{os.path.basename(r['a'])} <-> {os.path.basename(r['b'])}")


if __name__ == "__main__":
    main()
