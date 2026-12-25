"""Forecast a UK scenario using the Quartz model bundled in the pinned wheel and live weather."""

import argparse
import contextlib
import itertools
import json
import math
import os
import sys
from datetime import UTC, datetime
from unittest.mock import patch


def curve(frame):
    series = frame["power_kw"]
    times = series.index
    if len(times) != 192 or any(
        (b - a).total_seconds() != 900 for a, b in itertools.pairwise(times)
    ):
        raise ValueError("Expected 48 hours of quarter-hourly output")
    if not all(math.isfinite(v) for v in series):
        raise ValueError("Missing or invalid power")
    return {
        "steps": len(times),
        "step_minutes": 15,
        "horizon_hours": 48,
        "timezone": "UTC",
        "forecast_total_kwh": round(math.fsum(series) * 0.25, 2),
        "peak_kw": round(max(series), 3),
        "series": [
            {"ts": t.isoformat(), "kw": round(float(v), 4)} for t, v in series.items()
        ],
    }


def predict(args):
    os.environ.update(HF_HUB_OFFLINE="1", HF_HUB_DISABLE_TELEMETRY="1")
    import requests_cache
    from quartz_solar_forecast.forecast import run_forecast
    from quartz_solar_forecast.pydantic_models import PVSite

    site = PVSite(
        latitude=args.lat,
        longitude=args.lon,
        capacity_kwp=args.kwp,
        tilt=args.tilt,
        orientation=args.orientation,
    )
    now = datetime.now(UTC).replace(tzinfo=None, minute=0, second=0, microsecond=0)
    # Avoid creating a shared disk cache of the member's weather queries.
    init = requests_cache.CachedSession.__init__

    def ephemeral(self, *a, **kw):
        kw["backend"] = "memory"
        init(self, *a, **kw)

    with patch.object(requests_cache.CachedSession, "__init__", ephemeral):
        frame = run_forecast(site=site, ts=now, nwp_source="icon")
    return dict(site=vars(args), scaled_from_4_kwp=args.kwp > 4, **curve(frame))


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--online", action="store_true", required=True)
    for field in ("lat", "lon", "kwp", "tilt", "orientation"):
        cli.add_argument(field, type=float)
    args = cli.parse_args()
    if not (
        49 <= args.lat <= 61
        and -9 <= args.lon <= 2
        and 0 < args.kwp <= 1e9
        and 0 <= args.tilt <= 90
        and 0 <= args.orientation < 360
    ):
        cli.error("Invalid site, capacity or angles")
    with contextlib.redirect_stdout(sys.stderr):
        result = predict(args)
    print(json.dumps(result, allow_nan=False))
