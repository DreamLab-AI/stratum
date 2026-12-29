//! `links`: whether each link and picture of the documents leads somewhere.

use serde_json::{json, Value};

use crate::{
    docs::{Docs, Target},
    report::{count, escape, escape_short, short, Refusal, Report},
};

/// The most faults listed. All are counted.
const LISTED: usize = 5_000;
/// The most characters shown of an address.
const SHOWN: usize = 300;

pub fn run(docs: &str) -> Result<Report, Refusal> {
    let docs = Docs::open(docs)?;
    let (mut local, mut external, mut source) = (0usize, 0usize, 0usize);
    let mut faults: Vec<Value> = Vec::new();
    let mut broken = 0usize;
    let mut out = String::new();
    for (file, page) in &docs.pages {
        for link in &page.doc.links {
            let why = match docs.resolve(file, &link.dest) {
                Target::Broken(why) => why,
                Target::External if link.image => {
                    "a picture is not loaded from another host".to_owned()
                }
                Target::Page(..) | Target::Source(_) if link.image => "not a picture".to_owned(),
                Target::Page(..) | Target::File(_) => {
                    local += 1;
                    continue;
                }
                Target::External => {
                    external += 1;
                    continue;
                }
                Target::Source(_) => {
                    source += 1;
                    continue;
                }
            };
            broken += 1;
            if broken > LISTED {
                continue;
            }
            out.push_str(&format!(
                "{}:{}: {}: {}\n",
                escape(file),
                link.line,
                escape_short(&link.dest, SHOWN),
                why
            ));
            let (dest, link_cut) = short(&link.dest, SHOWN);
            faults.push(json!({"file": file, "line": link.line, "link": dest, "link_cut": link_cut, "reason": why}));
        }
    }
    if broken > LISTED {
        out.push_str(&format!("{} more not listed\n", broken - LISTED));
    }
    let not_read = docs.not_read();
    for item in &not_read {
        out.push_str(&format!("not read: {item}\n"));
    }
    out.push_str(&format!(
        "{}: {local} local, {external} external (not opened), {source} to source (see citations), {}\n",
        count(docs.pages.len(), "document"),
        count(broken + not_read.len(), "fault")
    ));
    Ok(Report {
        text: out,
        findings: broken + not_read.len(),
        json: json!({"check": "links", "documents": docs.pages.len(), "local": local, "external_not_opened": external, "source": source, "faults": faults, "faults_not_listed": broken.saturating_sub(LISTED), "not_read": not_read}),
    })
}

#[cfg(test)]
mod tests {
    use super::{run, LISTED};

    /// The exit status is worked out from `findings`, so that has to count
    /// the faults and not the lines of the list.
    #[test]
    fn faults_that_are_not_listed_are_counted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let text = "[a](x)\n".repeat(LISTED + 2);
        std::fs::write(dir.path().join("a.md"), text).expect("write");
        let report = run(dir.path().to_str().expect("UTF-8")).expect("report");
        assert_eq!(report.findings, LISTED + 2);
        assert_eq!(report.json["faults"].as_array().map(Vec::len), Some(LISTED));
        assert_eq!(report.json["faults_not_listed"], 2);
        assert!(report.text.contains("\n2 more not listed\n"));
        assert!(report.text.ends_with(", 5002 faults\n"));
    }
}
