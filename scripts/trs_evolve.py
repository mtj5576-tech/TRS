#!/usr/bin/env python3
"""TRS Phase 4 Offline RSI Evolution Engine.

Reads experience trajectories (.trs/experience.jsonl), evaluates candidate
strategy mutations against live TRS-Bench execution, and promotes improved
generations monotonically (inspired by DSPy / TextGrad / AlphaEvolve).
"""

from __future__ import annotations

import argparse
import copy
import datetime as dt
import json
import pathlib
import subprocess
import sys
from collections import Counter
from typing import Any


def load_experiences(path: pathlib.Path) -> list[dict[str, Any]]:
    if not path.exists():
        return []
    records: list[dict[str, Any]] = []
    for raw_line in path.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if not line:
            continue
        records.append(json.loads(line))
    return records


def run_trs_bench(trs_bin: pathlib.Path, bench_dir: pathlib.Path) -> dict[str, Any]:
    proc = subprocess.run(
        [str(trs_bin), "bench", str(bench_dir)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    if proc.returncode != 0 and not proc.stdout.strip():
        raise RuntimeError(f"trs bench failed (exit {proc.returncode}): {proc.stderr}")
    return json.loads(proc.stdout)


def compute_fitness(
    bench_report: dict[str, Any],
    experiences: list[dict[str, Any]],
    strategy: dict[str, Any],
) -> dict[str, float]:
    cases_total = max(1, int(bench_report.get("cases_total", 1)))
    fixtures_total = max(1, int(bench_report.get("fixtures_total", 1)))
    bench_rate = (
        int(bench_report.get("cases_passed", 0))
        + int(bench_report.get("fixtures_passed", 0))
    ) / (cases_total + fixtures_total)

    if experiences:
        exp_pass_rate = sum(1 for r in experiences if r.get("passed")) / len(experiences)
        avg_repairs = sum(int(r.get("sap_repairs_count", 0)) for r in experiences) / len(experiences)
        avg_rounds = sum(max(1, int(r.get("verification_rounds", 1))) for r in experiences) / len(experiences)
        unconfirmed_rate = (
            sum(1 for r in experiences if int(r.get("unconfirmed_assumptions", 0)) > 0)
            / len(experiences)
        )
    else:
        exp_pass_rate = bench_rate
        avg_repairs = 0.0
        avg_rounds = 1.0
        unconfirmed_rate = 0.0

    # Reward strategies that capture recurring lessons and strengthen policy penalty ordering.
    weights = strategy.get("treefinement_weights", {})
    ordering_bonus = 0.02 if (
        int(weights.get("error_weight", 0))
        > int(weights.get("policy_weight", 0))
        > int(weights.get("warning_weight", 0))
    ) else 0.0
    lesson_coverage = min(1.0, len(strategy.get("learned_lessons", [])) / 5.0)
    prompt_coverage = min(1.0, len(strategy.get("recurring_gap_prompts", [])) / 4.0)

    repair_efficiency = 1.0 - (avg_repairs / (1.0 + avg_repairs))
    round_efficiency = 1.0 / avg_rounds

    score = (
        0.45 * bench_rate
        + 0.25 * exp_pass_rate
        + 0.12 * repair_efficiency
        + 0.10 * round_efficiency
        + 0.04 * lesson_coverage
        + 0.02 * prompt_coverage
        + ordering_bonus
        - 0.02 * unconfirmed_rate
    )
    return {
        "fitness": round(score, 6),
        "bench_rate": round(bench_rate, 4),
        "experience_pass_rate": round(exp_pass_rate, 4),
        "avg_sap_repairs": round(avg_repairs, 3),
        "avg_verification_rounds": round(avg_rounds, 3),
    }


def mine_experience_signals(experiences: list[dict[str, Any]]) -> dict[str, Any]:
    lesson_counts: Counter[str] = Counter()
    task_counts: Counter[str] = Counter()
    high_conflict_count = 0
    high_assumption_count = 0

    for rec in experiences:
        task_counts[str(rec.get("task_kind", "unknown"))] += 1
        if int(rec.get("conflicts_detected", 0)) > 0:
            high_conflict_count += 1
        if int(rec.get("unconfirmed_assumptions", 0)) > 0:
            high_assumption_count += 1
        for lesson in rec.get("lessons", []):
            cleaned = str(lesson).strip()
            if cleaned:
                lesson_counts[cleaned] += 1

    return {
        "total_trajectories": len(experiences),
        "task_distribution": dict(task_counts),
        "conflict_trajectories": high_conflict_count,
        "assumption_gap_trajectories": high_assumption_count,
        "top_lessons": [item for item, _ in lesson_counts.most_common(8)],
    }


def propose_mutations(
    base: dict[str, Any], signals: dict[str, Any]
) -> list[tuple[str, dict[str, Any]]]:
    candidates: list[tuple[str, dict[str, Any]]] = []

    # Candidate 1: Distill top empirical lessons & recurring conflict guardrails
    c1 = copy.deepcopy(base)
    existing_lessons = list(dict.fromkeys(c1.get("learned_lessons", []) + signals["top_lessons"]))
    c1["learned_lessons"] = existing_lessons[:10]
    prompts = list(c1.get("recurring_gap_prompts", []))
    if signals["conflict_trajectories"] > 0:
        hint = "Resolve mutually exclusive memory/threading/ABI constraints at L1 Egglog before code generation."
        if hint not in prompts:
            prompts.append(hint)
    if signals["assumption_gap_trajectories"] > 0:
        hint = "Surface clock-skew, overflow, and error-handling assumptions explicitly at H2/H3 checkpoints."
        if hint not in prompts:
            prompts.append(hint)
    c1["recurring_gap_prompts"] = prompts
    candidates.append(("distill-lessons-and-guardrails", c1))

    # Candidate 2: Tighten policy violation penalty weight in Treefinement search
    c2 = copy.deepcopy(c1)
    c2["treefinement_weights"]["policy_weight"] = max(
        60, int(c2["treefinement_weights"].get("policy_weight", 50))
    )
    c2["sap_custom_aliases"]["no_std"] = "no_heap_alloc"
    c2["sap_custom_aliases"]["zero_panic"] = "no_panic_in_lib"
    candidates.append(("tighten-policy-weights-and-aliases", c2))

    return candidates


def render_report(
    promoted: bool,
    mutation_name: str,
    prev_gen: int,
    new_gen: int,
    base_metrics: dict[str, float],
    best_metrics: dict[str, float],
    bench_report: dict[str, Any],
    signals: dict[str, Any],
) -> str:
    timestamp = dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    lines = [
        "# TRS Offline RSI Evolution Report",
        "",
        f"- Timestamp (UTC): {timestamp}",
        f"- Bench Suite: {bench_report.get('suite')} v{bench_report.get('version')} ({bench_report.get('cases_passed')}/{bench_report.get('cases_total')} cases, {bench_report.get('fixtures_passed')}/{bench_report.get('fixtures_total')} fixtures, {bench_report.get('total_elapsed_ms')} ms)",
        f"- Experience Trajectories Analyzed: {signals['total_trajectories']}",
        f"- Base Generation: g{prev_gen} (fitness={base_metrics['fitness']})",
        f"- Best Candidate: {mutation_name} (fitness={best_metrics['fitness']})",
        f"- Promotion Decision: {'PROMOTED to g' + str(new_gen) if promoted else 'RETAINED g' + str(prev_gen)}",
        "",
        "## Empirical Signals Mined",
        "",
        f"- Task Distribution: {json.dumps(signals['task_distribution'], ensure_ascii=False)}",
        f"- Conflict Trajectories: {signals['conflict_trajectories']}",
        f"- Assumption Gap Trajectories: {signals['assumption_gap_trajectories']}",
        "",
        "## Top Distilled Lessons",
        "",
    ]
    if signals["top_lessons"]:
        for lesson in signals["top_lessons"]:
            lines.append(f"- {lesson}")
    else:
        lines.append("- None recorded yet; run agent tasks with trs_record_experience to populate.")
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description="TRS Phase 4 Offline RSI Evolution Driver")
    parser.add_argument("--trs-bin", required=True, help="Path to compiled trs executable")
    parser.add_argument("--bench-dir", default="benchmarks/trs-bench", help="Path to TRS-Bench dir")
    parser.add_argument("--experience", default=".trs/experience.jsonl", help="Path to experience JSONL")
    parser.add_argument("--strategy", default="evolve/strategy.json", help="Path to active strategy JSON")
    parser.add_argument("--history", default="evolve/history.jsonl", help="Path to evolution history JSONL")
    parser.add_argument("--report", default="evolve/EVOLUTION_REPORT.md", help="Output markdown report path")
    args = parser.parse_args()

    trs_bin = pathlib.Path(args.trs_bin)
    bench_dir = pathlib.Path(args.bench_dir)
    exp_path = pathlib.Path(args.experience)
    strategy_path = pathlib.Path(args.strategy)
    history_path = pathlib.Path(args.history)
    report_path = pathlib.Path(args.report)

    base_strategy = json.loads(strategy_path.read_text(encoding="utf-8"))
    experiences = load_experiences(exp_path)
    bench_report = run_trs_bench(trs_bin, bench_dir)
    signals = mine_experience_signals(experiences)

    base_metrics = compute_fitness(bench_report, experiences, base_strategy)
    best_name = "baseline"
    best_strategy = base_strategy
    best_metrics = base_metrics

    for name, candidate in propose_mutations(base_strategy, signals):
        metrics = compute_fitness(bench_report, experiences, candidate)
        if metrics["bench_rate"] >= base_metrics["bench_rate"] and metrics["fitness"] > best_metrics["fitness"]:
            best_name = name
            best_strategy = candidate
            best_metrics = metrics

    prev_gen = int(base_strategy.get("generation", 0))
    promoted = best_name != "baseline" and bool(bench_report.get("all_passed", False))
    new_gen = prev_gen + 1 if promoted else prev_gen

    if promoted:
        best_strategy["parent_generation"] = prev_gen
        best_strategy["generation"] = new_gen
        best_strategy["fitness_score"] = best_metrics["fitness"]
        strategy_path.write_text(
            json.dumps(best_strategy, indent=2, ensure_ascii=False) + "\n",
            encoding="utf-8",
        )

    history_entry = {
        "timestamp_utc": dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "prev_generation": prev_gen,
        "new_generation": new_gen,
        "promoted": promoted,
        "selected_mutation": best_name,
        "base_metrics": base_metrics,
        "best_metrics": best_metrics,
        "bench_all_passed": bench_report.get("all_passed", False),
        "trajectories_count": len(experiences),
    }
    history_path.parent.mkdir(parents=True, exist_ok=True)
    with history_path.open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(history_entry, ensure_ascii=False) + "\n")

    report_md = render_report(
        promoted,
        best_name,
        prev_gen,
        new_gen,
        base_metrics,
        best_metrics,
        bench_report,
        signals,
    )
    report_path.write_text(report_md, encoding="utf-8")

    print(json.dumps(history_entry, indent=2, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
