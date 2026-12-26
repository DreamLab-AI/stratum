#!/usr/bin/env python3
"""Repeatability: compare two isaac-motion-export/1 directories sample by sample.

    compare_runs.py <export_a> <export_b> [--tol-pos 1e-4] [--tol-rot 1e-4]

Same configuration and seed should reproduce a trajectory within the backend's tolerance, not
necessarily bit for bit (GPU solvers are not promised deterministic). The tolerances are declared
here before the comparison, the worst deviations are reported, and a numerically equal result is
reported as such rather than assumed. Exit 0 within tolerance, 3 outside, 2 on a structural mismatch.
"""
import json
import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import motion_export as me  # noqa: E402


def main(argv):
    import argparse
    parser = argparse.ArgumentParser()
    parser.add_argument("a_dir")
    parser.add_argument("b_dir")
    parser.add_argument("--tol-pos", type=float, default=1e-4)
    parser.add_argument("--tol-rot", type=float, default=1e-4)
    args = parser.parse_args(argv)
    a_dir, b_dir = args.a_dir, args.b_dir
    tol_pos, tol_rot = args.tol_pos, args.tol_rot
    if not all(math.isfinite(v) and v >= 0 for v in (tol_pos, tol_rot)):
        parser.error("use finite non-negative tolerances")
    ha, sa, _ = me.validate(a_dir)
    hb, sb, _ = me.validate(b_dir)
    if (ha != hb or any(x["t"] != y["t"] or x["step"] != y["step"] or x["bodies"].keys() != y["bodies"].keys()
                        for x, y in zip(sa, sb))):
        print(json.dumps({"pass": False, "error": "structure differs (sample count, time model or bodies)"}))
        return 2
    worst_pos = worst_rot = 0.0
    identical = True
    for x, y in zip(sa, sb):
        identical &= x == y
        for bid, bx in x["bodies"].items():
            by = y["bodies"][bid]
            worst_pos = max(worst_pos, math.dist(bx["p"], by["p"]))
            dot = max(-1.0, min(1.0, abs(sum(p * q for p, q in zip(bx["q"], by["q"])) / (math.hypot(*bx["q"]) * math.hypot(*by["q"])))))
            worst_rot = max(worst_rot, 2.0 * math.atan2(math.sqrt(max(0.0, 1.0 - dot * dot)), dot))
    report = {"samples": len(sa), "equal_states": identical, "worst_position_m": worst_pos,
              "worst_rotation_rad": worst_rot, "tolerances": {"position_m": tol_pos, "rotation_rad": tol_rot},
              "pass": worst_pos <= tol_pos and worst_rot <= tol_rot}
    print(json.dumps(report))
    return 0 if report["pass"] else 3


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
