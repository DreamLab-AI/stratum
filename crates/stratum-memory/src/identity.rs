//! Compatibility with the governed writer's version 1 effective embedding pin.
//! The fingerprint identifies geometry. It does not authenticate the endpoint.
use anyhow::{ensure, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(super) const PROBE: &str =
    "agentbox embedding identity probe v1: the quick brown fox jumps over the lazy dog.";
const DIM: usize = 384;

pub(super) fn parse_pin(value: &str) -> Result<String, String> {
    match value.strip_prefix("emb1-384-") {
        Some(h)
            if h.len() == 16
                && h.bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) =>
        {
            Ok(value.to_owned())
        }
        _ => Err("expected emb1-384- followed by 16 lowercase hex digits".into()),
    }
}

// Match Number(v.toFixed(4)) including negative zero and exact half steps.
// Multiplication can round an almost-half up to a half. The fused operation
// recovers the sign of that rounding error before the integer rounding step.
fn quantise(v: f64) -> String {
    let scaled = v.abs() * 10_000.;
    let rounded =
        if scaled.fract().total_cmp(&0.5).is_eq() && v.abs().mul_add(10_000., -scaled) < 0.0 {
            scaled.floor()
        } else {
            scaled.round()
        };
    if rounded == 0.0 {
        "0".into()
    } else {
        (rounded.copysign(v) / 10_000.).to_string()
    }
}

fn fingerprint(vector: &[f64]) -> String {
    let text = vector
        .iter()
        .copied()
        .map(quantise)
        .collect::<Vec<_>>()
        .join(",");
    let hash = hex::encode(Sha256::digest(text.as_bytes()));
    format!("emb1-384-{}", &hash[..16])
}

fn vector(row: &Value) -> Result<Vec<f64>> {
    let data = row["embedding"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing embedding vector"))?;
    ensure!(data.len() == DIM, "expected a 384-dimensional embedding");
    let values = data
        .iter()
        .map(|v| {
            v.as_f64()
                .ok_or_else(|| anyhow::anyhow!("non-numeric embedding component"))
        })
        .collect::<Result<Vec<_>>>()?;
    let norm = values.iter().map(|x| x * x).sum::<f64>();
    ensure!(
        norm.is_finite() && norm > 0.0,
        "invalid embedding magnitude"
    );
    Ok(values)
}

/// A probe alone at startup and health checks, or a probe paired with a
/// caller's input in the same request. Unpinned calls have only one input.
#[derive(Clone, Copy)]
pub(super) enum Expected<'a> {
    Single,
    Probe(&'a str),
    Paired(&'a str),
}

pub(super) fn decode(response: &Value, expected: Expected<'_>) -> Result<Vec<f64>> {
    let rows = response["data"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing embedding data"))?;
    let (first, second) = match (expected, rows.as_slice()) {
        (Expected::Single | Expected::Probe(_), [only]) => (only, None),
        (Expected::Paired(_), [a, b]) => {
            // Xinference may use an offset shared with concurrent requests.
            let (Some(i), Some(j)) = (a["index"].as_u64(), b["index"].as_u64()) else {
                anyhow::bail!("missing paired embedding indices")
            };
            ensure!(i.abs_diff(j) == 1, "ambiguous paired embedding indices");
            if i < j {
                (a, Some(b))
            } else {
                (b, Some(a))
            }
        }
        _ => anyhow::bail!("unexpected number of embedding rows"),
    };
    let values = vector(first)?;
    if let Expected::Probe(pin) | Expected::Paired(pin) = expected {
        ensure!(
            fingerprint(&values) == pin,
            "embedding identity differs from the configured pin"
        );
    }
    match second {
        Some(row) => vector(row),
        None => Ok(values),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn repeat(pattern: &[f64]) -> Vec<f64> {
        pattern.iter().copied().cycle().take(DIM).collect()
    }

    #[test]
    fn reference_pins_match_at_rounding_boundaries() {
        // Computed with Agentbox 62a4d46f2 embedding-identity.js.
        for (pattern, pin) in [
            (&[1., 0.][..], "emb1-384-cfcd5063880d0b44"),
            (
                &[
                    0.03125, -0.03125, 0.09375, -0.09375, -0.00001, 0.00005, 0.00015, 0.00025,
                    0.12345, 0.12545,
                ],
                "emb1-384-fed8fb5186ef156c",
            ),
            (
                &[0.123_456_78, 0.06, 0., 0.000_099, -0.000_001],
                "emb1-384-380192283f810197",
            ),
        ] {
            assert_eq!(fingerprint(&repeat(pattern)), pin);
            assert_eq!(parse_pin(pin).expect("pin"), pin);
        }
        for invalid in [
            "true",
            "emb1-384-",
            "emb1-384-ABCDEF1234567890",
            "emb1-768-cfcd5063880d0b44",
        ] {
            assert!(parse_pin(invalid).is_err(), "accepted {invalid}");
        }
    }

    #[test]
    fn paired_result_rejects_swaps_and_ambiguous_indices() {
        let probe = repeat(&[1., 0.]);
        let input = repeat(&[0., 1.]);
        let pin = fingerprint(&probe);
        let mut response =
            json!({"data":[{"index":12,"embedding":input},{"index":11,"embedding":probe}]});
        assert_eq!(
            decode(&response, Expected::Paired(&pin)).expect("paired"),
            input
        );
        assert!(decode(&response, Expected::Single).is_err(), "extra data");
        for bad in [json!(null), json!(12), json!(8)] {
            response["data"][1]["index"] = bad;
            assert!(
                decode(&response, Expected::Paired(&pin)).is_err(),
                "bad index"
            );
        }
        response["data"][1]["index"] = json!(11);
        response["data"][1]["embedding"] = json!(input);
        assert!(
            decode(&response, Expected::Paired(&pin)).is_err(),
            "same width swap"
        );
        response["data"][1]["embedding"] = json!(probe);
        for bad in [
            json!(vec![0.; 384]),
            json!(vec![1.; 383]),
            json!(vec!["x"; 384]),
        ] {
            response["data"][0]["embedding"] = bad;
            assert!(
                decode(&response, Expected::Paired(&pin)).is_err(),
                "invalid vector"
            );
        }
    }

    #[test]
    #[ignore = "requires Node and STRATUM_TEST_EMBED_IDENTITY pointing at the reviewed reference JS module"]
    fn compare_reference_module() {
        let module = std::env::var_os("STRATUM_TEST_EMBED_IDENTITY").expect("reference path");
        let output = std::process::Command::new("node")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").expect("path"))
            .args([
                "-e",
                r"
                const ref=require(process.argv[1]);
                const rows=Array.from({length:64},(_,k)=>{
                    const vector=Array.from({length:384},(_,i)=> k%2 ?
                        (i-192+k+0.5)/10000 : Math.sin(k*384+i)/14);
                    return [vector,ref.fingerprintVector(vector)];
                });
                console.log(JSON.stringify([ref.PROBE_TEXT,rows]));
            ",
            ])
            .arg(module)
            .output()
            .expect("node");
        assert!(output.status.success(), "reference module failed");
        let (probe, rows): (String, Vec<(Vec<f64>, String)>) =
            serde_json::from_slice(&output.stdout).expect("reference vectors");
        assert_eq!(probe, PROBE);
        assert_eq!(rows.len(), 64);
        for (values, pin) in rows {
            assert_eq!(fingerprint(&values), pin);
        }
    }
}
