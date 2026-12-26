//! Comparisons use only rows present in both samples.
use anyhow::{ensure, Context, Result};
use chrono::{Days, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize, Deserialize)]
pub struct Row {
    #[serde(default)]
    keys: Vec<String>,
    clicks: f64,
    impressions: f64,
    ctr: f64,
    position: f64,
}
#[derive(Serialize, Deserialize)]
pub struct Sample {
    pub queries: Vec<Row>,
    pub pages: Vec<Row>,
}

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    pub site: String,
    pub end: NaiveDate,
    pub days: u32,
    pub summary: Vec<Row>,
    pub devices: Vec<Row>,
    pub query_pages: Vec<Row>,
    pub overall: Sample,
    pub recent: Sample,
    pub previous: Sample,
}

pub fn start(end: NaiveDate, days: u32) -> Result<NaiveDate> {
    ensure!((1..=365).contains(&days), "Invalid window");
    end.checked_sub_days(Days::new((days - 1).into()))
        .context("Invalid date range")
}

fn validate(rows: &[Row], keys: usize, max: usize) -> Result<()> {
    let mut unique = BTreeSet::new();
    ensure!(rows.len() <= max, "Unexpected row count");
    for r in rows {
        ensure!(
            r.keys.len() == keys
                && r.keys.iter().all(|k| !k.trim().is_empty())
                && unique.insert(&r.keys),
            "Invalid or duplicate dimension keys"
        );
        ensure!(
            r.clicks >= 0.
                && r.impressions >= 0.
                && (0.0..=1.0).contains(&r.ctr)
                && r.position >= 0.,
            "Invalid metrics"
        );
    }
    Ok(())
}

fn changes(current: &[Row], prior: &[Row]) -> Value {
    let by_key: BTreeMap<_, _> = prior.iter().map(|r| (&r.keys[0], r)).collect();
    let mut rows:Vec<_>=current.iter().filter_map(|r| {
        let p=by_key.get(&r.keys[0])?;
        Some((r.clicks-p.clicks,json!({"key":r.keys[0],"clicks":r.clicks,"previous_clicks":p.clicks,"delta":r.clicks-p.clicks,
            "position":r.position,"previous_position":p.position})))
    }).collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    json!({"recent_only":current.len()-rows.len(),"previous_only":prior.len()-rows.len(),"matched":rows.into_iter().map(|r|r.1).collect::<Vec<_>>()})
}

impl Snapshot {
    pub fn analyse(&self) -> Result<Value> {
        ensure!(!self.site.trim().is_empty(), "Missing site");
        let first = start(self.end, self.days)?;
        let prior_start = start(self.end, 56)?;
        validate(&self.summary, 0, 1)?;
        validate(&self.devices, 1, 10)?;
        validate(&self.query_pages, 2, 1000)?;
        for (sample, max) in [
            (&self.overall, 1000),
            (&self.recent, 200),
            (&self.previous, 200),
        ] {
            validate(&sample.queries, 1, max)?;
            validate(&sample.pages, 1, max)?;
        }
        ensure!(
            !self.summary.is_empty()
                || (self.overall.queries.is_empty()
                    && self.overall.pages.is_empty()
                    && self.devices.is_empty()
                    && self.query_pages.is_empty()),
            "Missing total for populated window"
        );
        let mut buckets = BTreeMap::from([
            ("1-3", vec![]),
            ("4-10", vec![]),
            ("11-20", vec![]),
            ("21+", vec![]),
        ]);
        for row in &self.overall.queries {
            let group = if row.position <= 3. {
                "1-3"
            } else if row.position <= 10. {
                "4-10"
            } else if row.position <= 20. {
                "11-20"
            } else {
                "21+"
            };
            buckets.get_mut(group).unwrap().push(row);
        }
        for group in buckets.values_mut() {
            group.sort_by(|a, b| b.impressions.total_cmp(&a.impressions));
        }
        let mut overlaps: BTreeMap<&str, Vec<&Row>> = BTreeMap::new();
        for row in &self.query_pages {
            overlaps.entry(&row.keys[0]).or_default().push(row);
        }
        overlaps.retain(|_, rows| rows.len() > 1);
        let top = |rows: &Vec<Row>| {
            let mut rows: Vec<_> = rows.iter().collect();
            rows.sort_by(|a, b| b.clicks.total_cmp(&a.clicks));
            json!(rows.into_iter().take(50).collect::<Vec<_>>())
        };
        Ok(
            json!({"site":self.site,"from":first,"to":self.end,"summary":self.summary.first(),"devices":self.devices,
            "top_queries":top(&self.overall.queries),"top_pages":top(&self.overall.pages),
            "position_buckets":buckets,"queries_with_multiple_pages":overlaps,
            "comparison":{"previous_from":prior_start,"previous_to":start(self.end,29)?,"recent_from":start(self.end,28)?,"recent_to":self.end,
            "queries":changes(&self.recent.queries,&self.previous.queries),"pages":changes(&self.recent.pages,&self.previous.pages)},
            "coverage":"Top rows only. CTR is a fraction. Missing keys do not imply zero traffic. Multiple pages for a query require review."}),
        )
    }
}
