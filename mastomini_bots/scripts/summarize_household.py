"""Produce the household comparison tables offline from the five original logs."""
import argparse
import json
from collections import Counter
from decimal import Decimal
from math import ceil
from pathlib import Path
from statistics import mean

# Daily mix for a sensitivity analysis. The game advances once a week.
MIX = {
    "booster": ("gemma", 0),
    "memory": ("gemma", 5),
    "reply": ("gemma26", 5),
    "post": ("gemma26", 2),
    "game": ("gemma26", Decimal(1) / 7),
    "claim": ("gemma26", 2),
    "item": ("mistral", 1),
}
TASKS = [*MIX, "sre"]


def cost(row):
    return Decimal(row["usd"])


def score(rows):
    if not rows:
        return "–"
    return f"{sum(not row['error'] for row in rows)}/{len(rows)}"


def table(data):
    print("| Model |", " | ".join(TASKS), "| USD per 1k | p95 seconds |")
    print("| --- |" + " ---: |" * (len(TASKS) + 2))
    for tag in sorted({row['candidate'] for row in data}):
        rows = [row for row in data if row["candidate"] == tag]
        scores = [score([r for r in rows if r["task"] == t]) for t in TASKS]
        times = sorted(r["latency"] for r in rows)
        p95 = times[ceil(len(times) * .95) - 1]
        price = 1000 * mean(map(cost, rows))
        print(f"| `{rows[0]['model']}` |", " | ".join(scores), f"| {price:.5f} | {p95:.2f} |")
    print()


def summarize(root):
    runs = {}
    for wave in ("smoke", "run1", "run2", "run3", "stress"):
        with (root / f"hh-{wave}.jsonl").open(encoding="utf-8") as log:
            runs[wave] = [json.loads(line) for line in log]
    all_rows = sum(runs.values(), [])
    if not all("usd" in r and "provider" in r for r in all_rows):
        raise ValueError("Unresolved charges. Reconcile before reporting actual spend.")
    print(f"**{len(all_rows):,} responses across {len(set(r['model'] for r in all_rows))} models. "
          f"Total billed USD {sum(map(cost, all_rows))}.**\n")
    print("| Wave | Calls | USD |\n| --- | ---: | ---: |")
    for name, rows in runs.items():
        print(f"| {name} | {len(rows)} | {sum(map(cost, rows))} |")
    print("\n## Original prompts\n")
    table(runs["run1"])
    tuned = runs["run2"] + runs["run3"] + runs["stress"]
    print("## Tuned prompts including held-out and stress cases\n")
    table(tuned)
    print("## Final stress wave alone\n")
    table(runs["stress"])
    print("## Annual sensitivity\n")
    print("| Task | Model alias | Calls per day | Mean USD per 1k |\n| --- | --- | ---: | ---: |")
    base = Decimal(0)
    for task, (name, count) in MIX.items():
        price = mean(cost(r) for r in tuned if r["candidate"] == name and r["task"] == task)
        if task == "booster":
            boost = price
        base += price * count
        rate = "varies" if not count else "1 per week" if task == "game" else str(count)
        print(f"| {task} | {name} | {rate} | {1000*price:.5f} |")
    print("\n| Booster decisions per day | Annual USD |\n| ---: | ---: |")
    for n in (0, 20, 100, 200):
        print(f"| {n} | {365*(base+n*boost):.2f} |")
    print("\n## Providers actually sampled across all waves\n")
    for name in sorted(set(r["model"] for r in all_rows)):
        providers = Counter(r["provider"] for r in all_rows if r["model"] == name)
        print(f"- `{name}` " + ", ".join(f"{p} ({n})" for p, n in providers.most_common()))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    summarize(parser.parse_args().directory)
