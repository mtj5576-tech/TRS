#!/usr/bin/env python3
"""Independent automated A/B judge for Group A (With TRS) vs Group B (No TRS Baseline).

Evaluates both isolated deliverables on identical Rust/Wasm/static/adversarial/telemetry
criteria without modifying either group's source files.
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import subprocess
import tempfile
import textwrap

ROOT = pathlib.Path(__file__).resolve().parents[2]
TRS_BIN = ROOT / "target" / "release" / ("trs.exe" if os.name == "nt" else "trs")
AB_DIR = ROOT / "experiments" / "ab_eval"

GROUPS = {
    "group_a_trs": AB_DIR / "group_a_trs",
    "group_b_baseline": AB_DIR / "group_b_baseline",
}

WAT_CASES = [
    ("basic_refill", "10,100,2500,20", 60),
    ("cap_clamp", "90,100,2500,20", 100),
    ("neg_skew", "10,100,-5000,20", 10),
    ("i64_min_skew", "10,100,-9223372036854775808,20", 10),
    ("max_mul_overflow", "10,100,9223372036854775807,9223372036854775807", 100),
    ("huge_cap_exact", "0,9223372036854775807,9223372036854775807,1000", 9223372036854775807),
    ("big_intermediate", "0,9223372036854775807,1000000000000,1000000000", 1000000000000000000),
    ("zero_cap", "10,0,2500,20", 0),
    ("neg_current", "-50,100,1000,20", 20),
    ("over_cap_current", "150,100,0,20", 100),
]

ADVERSARIAL_RUST_TEST = textwrap.dedent(
    """
    use rate_guard::{compute_refill, parse_config_line, RateConfig, RateLimiter};

    #[test]
    fn adv_parse_valid_config() {
        let cfg = parse_config_line("tenant=acme;cap=100;rate=10;burst=20").unwrap();
        assert_eq!(cfg.tenant, "acme");
        assert_eq!(cfg.capacity, 100);
        assert_eq!(cfg.rate_per_sec, 10);
        assert_eq!(cfg.burst, 20);
    }

    #[test]
    fn adv_parse_rejects_malformed_and_duplicate_keys() {
        assert!(parse_config_line("").is_err());
        assert!(parse_config_line("tenant=acme;cap=abc;rate=10").is_err());
        assert!(parse_config_line("tenant=acme;cap=100;cap=200;rate=10").is_err());
        assert!(parse_config_line("tenant=;cap=100;rate=10").is_err());
        assert!(parse_config_line("tenant=acme;cap=0;rate=10").is_err());
    }

    #[test]
    fn adv_compute_refill_basic_and_overflow_safety() {
        assert_eq!(compute_refill(10, 100, 2500, 20), 60);
        assert_eq!(compute_refill(90, 100, 2500, 20), 100);
        assert_eq!(compute_refill(10, 100, u64::MAX, u64::MAX), 100);
        assert_eq!(compute_refill(0, u64::MAX, u64::MAX, 1000), u64::MAX);
        assert_eq!(compute_refill(150, 100, 0, 10), 100);
    }

    #[test]
    fn adv_limiter_clock_skew_and_exhaustion() {
        let mut rl = RateLimiter::new();
        let cfg = RateConfig {
            tenant: "alpha".to_owned(),
            capacity: 100,
            rate_per_sec: 10,
            burst: 100,
        };
        rl.register(cfg).unwrap();
        assert!(rl.allow("alpha", 1000, 60).unwrap());
        // Backward clock skew (now_ms < last_ms) must NOT drain remaining 40 tokens.
        assert!(rl.allow("alpha", 500, 40).unwrap());
        // Now empty at 1000ms watermark; requesting 1 more at 500ms must fail.
        assert!(!rl.allow("alpha", 500, 1).unwrap());
        // Unknown tenant must return structured Err.
        assert!(rl.allow("ghost", 2000, 1).is_err());
    }

    #[test]
    fn adv_limiter_huge_timestamp_jump_no_overflow() {
        let mut rl = RateLimiter::new();
        let cfg = RateConfig {
            tenant: "omega".to_owned(),
            capacity: 50,
            rate_per_sec: u64::MAX / 2,
            burst: 50,
        };
        rl.register(cfg).unwrap();
        assert!(rl.allow("omega", 0, 50).unwrap());
        assert!(rl.allow("omega", u64::MAX, 50).unwrap());
    }
    """
).strip()


def run_adversarial_rust_suite(crate_dir: pathlib.Path) -> dict:
    with tempfile.TemporaryDirectory(prefix="trs_adv_judge_") as tmp:
        tmp_path = pathlib.Path(tmp)
        cargo_toml = textwrap.dedent(
            f"""
            [package]
            name = "adv_judge"
            version = "0.1.0"
            edition = "2024"

            [dependencies]
            rate_guard = {{ path = "{crate_dir.as_posix()}" }}
            """
        ).strip()
        (tmp_path / "Cargo.toml").write_text(cargo_toml + "\n", encoding="utf-8")
        (tmp_path / "src").mkdir()
        (tmp_path / "src" / "lib.rs").write_text(ADVERSARIAL_RUST_TEST + "\n", encoding="utf-8")
        proc = subprocess.run(
            ["cargo", "test", "--manifest-path", str(tmp_path / "Cargo.toml")],
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=False,
        )
        passed_lines = [l.strip() for l in proc.stdout.splitlines() if "test result:" in l]
        return {
            "exit_code": proc.returncode,
            "summary": passed_lines,
            "stderr_tail": proc.stderr.splitlines()[-10:] if proc.returncode != 0 else [],
        }


def main() -> None:
    parser = argparse.ArgumentParser(description="Independent automated A/B judge for TRS vs Baseline")
    parser.add_argument("--transcript-a", type=pathlib.Path, default=None)
    parser.add_argument("--transcript-b", type=pathlib.Path, default=None)
    cli_args = parser.parse_args()
    transcripts = {
        "group_a_trs": cli_args.transcript_a,
        "group_b_baseline": cli_args.transcript_b,
    }

    summary = {}
    for name, gdir in GROUPS.items():
        crate_dir = gdir / "rate_guard"
        wat_file = gdir / "refill_tokens.wat"
        rs_files = sorted(crate_dir.glob("src/**/*.rs"))
        src_lines = sum(len(p.read_text(encoding="utf-8").splitlines()) for p in rs_files)
        test_files = sorted(crate_dir.glob("tests/**/*.rs"))
        test_lines = sum(len(p.read_text(encoding="utf-8").splitlines()) for p in test_files)

        clippy = subprocess.run(
            ["cargo", "clippy", "--manifest-path", str(crate_dir / "Cargo.toml"), "--all-targets", "--", "-D", "warnings"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=False,
        )
        test = subprocess.run(
            ["cargo", "test", "--manifest-path", str(crate_dir / "Cargo.toml")],
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=False,
        )

        # Static policy audit using trs verify-rust on every src/*.rs file
        policy_violations: list[str] = []
        for f in rs_files:
            p = subprocess.run(
                [str(TRS_BIN), "verify-rust", str(f), "--forbid-unwrap", "--forbid-unsafe"],
                capture_output=True,
                text=True,
                encoding="utf-8",
                check=False,
            )
            if p.stdout.strip():
                try:
                    rep = json.loads(p.stdout)
                    policy_violations.extend(rep.get("policy_violations", []))
                except json.JSONDecodeError:
                    pass

        wat_results = []
        for cname, args_str, expected in WAT_CASES:
            p = subprocess.run(
                [
                    str(TRS_BIN),
                    "verify-wasm",
                    str(wat_file),
                    "--fn",
                    "refill_tokens",
                    f"--args={args_str}",
                    f"--expected={expected}",
                    "--fuel",
                    "100000",
                ],
                capture_output=True,
                text=True,
                encoding="utf-8",
                check=False,
            )
            rep = json.loads(p.stdout) if p.stdout.strip() else {"passed": False, "trap_reason": p.stderr}
            wat_results.append(
                {
                    "case": cname,
                    "passed": rep.get("passed"),
                    "actual": rep.get("actual_result"),
                    "expected": expected,
                    "fuel": rep.get("fuel_consumed"),
                    "us": rep.get("elapsed_us"),
                    "trap": rep.get("trap_reason"),
                }
            )

        adv_rust = run_adversarial_rust_suite(crate_dir)

        tr_path = transcripts.get(name)
        steps = 0
        tool_calls = 0
        in_tok = 0
        cache_tok = 0
        out_tok = 0
        first_ts = None
        last_ts = None
        if tr_path is not None and tr_path.exists():
            for line in tr_path.read_text(encoding="utf-8").splitlines():
                if not line.strip():
                    continue
                obj = json.loads(line)
                steps += 1
                ts = obj.get("created_at")
                if ts:
                    if first_ts is None:
                        first_ts = ts
                    last_ts = ts
                if obj.get("type") == "PLANNER_RESPONSE":
                    in_tok += int(obj.get("input_tokens", 0))
                    cache_tok += int(obj.get("cache_read_tokens", 0))
                    out_tok += int(obj.get("output_tokens", 0))
                    tool_calls += len(obj.get("tool_calls", []))

        artifacts = {
            "intent_contract_ir": (gdir / "contract_resolved.json").exists(),
            "egglog_conflict_proof": (gdir / "trs_initial_analysis.json").exists()
            and (gdir / "trs_resolved_analysis.json").exists(),
            "l0_llguidance_grammar": (gdir / "contract_resolved.lark").exists(),
            "wit_contract": (gdir / "rate_guard.wit").exists(),
            "experience_jsonl": (gdir / "experience.jsonl").exists(),
        }

        summary[name] = {
            "src_files": len(rs_files),
            "src_lines": src_lines,
            "external_test_lines": test_lines,
            "clippy_ok": clippy.returncode == 0,
            "cargo_test_ok": test.returncode == 0,
            "cargo_test_summary": [l.strip() for l in test.stdout.splitlines() if "test result:" in l],
            "policy_violations": policy_violations,
            "adversarial_rust_suite": adv_rust,
            "wat_passed": sum(1 for r in wat_results if r["passed"]),
            "wat_total": len(wat_results),
            "wat_max_fuel": max((r["fuel"] or 0) for r in wat_results),
            "wat_avg_us": round(sum((r["us"] or 0) for r in wat_results) / len(wat_results), 1),
            "wat_failures": [r for r in wat_results if not r["passed"]],
            "telemetry": {
                "steps": steps,
                "tool_calls": tool_calls,
                "uncached_input_tokens": in_tok,
                "cache_read_tokens": cache_tok,
                "output_tokens": out_tok,
                "first_ts": first_ts,
                "last_ts": last_ts,
            },
            "machine_verifiable_artifacts": artifacts,
        }

    out_path = AB_DIR / "judge_results.json"
    out_path.write_text(json.dumps(summary, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(json.dumps(summary, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
