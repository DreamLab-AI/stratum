"""Balanced feeder snapshot. Only numeric, operator-supplied parameters enter DSS."""

import argparse
import json
import math

import opendssdirect as dss


def run(kv, km, r, x, amps, export_kw, fault_mva, source_pu):
    if not all(
        math.isfinite(v) and 0 < v <= 1e7
        for v in (kv, km, r, x, amps, export_kw, fault_mva, source_pu)
    ):
        raise ValueError("Expected finite positive network parameters")
    if not 0.5 <= source_pu <= 1.5:
        raise ValueError("Check source per-unit voltage")
    engine = dss.NewContext()

    def command(line):
        engine.Text.Command(line)

    command(
        f"new circuit.screen basekv={kv} pu={source_pu} mvasc3={fault_mva} mvasc1={fault_mva}"
    )
    command(
        f"new line.feeder phases=3 bus1=sourcebus bus2=site length={km} units=km r1={r} x1={x} r0={r} x0={x} c1=0 c0=0 normamps={amps}"
    )
    command(
        f"new generator.array phases=3 bus1=site kv={kv} kw={export_kw} pf=1 model=1 vminpu=0.5 vmaxpu=1.5"
    )

    def snapshot(enabled):
        command(f"edit generator.array enabled={enabled}")
        engine.Solution.Solve()
        if not engine.Solution.Converged():
            raise RuntimeError("Load flow did not converge")
        engine.Circuit.SetActiveBus("site")
        voltage = max(engine.Bus.VMagAngle()[::2]) * math.sqrt(3) / (kv * 1000)
        if not 0.5 < voltage < 1.5:
            raise ValueError("Outside generator model range")
        engine.Circuit.SetActiveElement("line.feeder")
        return voltage, max(engine.CktElement.CurrentsMagAng()[::2])

    baseline, _ = snapshot("no")
    loaded, current = snapshot("yes")
    return {
        "export_kw": export_kw,
        "baseline_pu": baseline,
        "site_pu": loaded,
        "rise_pct_nominal": 100 * (loaded - baseline),
        "current_a": current,
        "loading_pct": 100 * current / amps,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("kv", "km", "r", "x", "amps", "export_kw", "fault_mva", "source_pu"):
        parser.add_argument("--" + name.replace("_", "-"), required=True, type=float)
    print(json.dumps(run(**vars(parser.parse_args())), allow_nan=False))
