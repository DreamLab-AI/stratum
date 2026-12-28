//! Okapi BM25 over short rows of text.
//!
//! The parameters (k1 1.5, b 0.75), the tokens (lower-cased runs of letters,
//! digits and underscores, two characters or longer) and the stop words are
//! those of the source project's search script, so that a plain query ranks
//! rows the way that script's scorer does. Nothing else of that script is
//! here: no synonym table, no query rewriting, no confidence threshold.

use std::collections::BTreeMap;

const K1: f64 = 1.5;
const B: f64 = 0.75;

const STOP_WORDS: &[&str] = &[
    "to", "in", "on", "at", "is", "of", "by", "or", "an", "if", "no", "so", "do", "be", "we", "it",
    "as", "the", "and", "for", "are", "was",
];

/// Split text into the terms that are indexed and searched.
pub fn terms(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|word| word.chars().count() >= 2 && !STOP_WORDS.contains(word))
        .map(str::to_owned)
        .collect()
}

/// The term counts of a fixed set of documents.
pub struct Index {
    counts: Vec<BTreeMap<String, u32>>,
    lengths: Vec<f64>,
    mean_length: f64,
    weights: BTreeMap<String, f64>,
}

impl Index {
    /// Index one document per item, in the order given.
    pub fn new(documents: impl IntoIterator<Item = String>) -> Self {
        let mut counts = Vec::new();
        let mut lengths = Vec::new();
        let mut holders: BTreeMap<String, u32> = BTreeMap::new();
        for document in documents {
            let words = terms(&document);
            lengths.push(words.len() as f64);
            let mut count: BTreeMap<String, u32> = BTreeMap::new();
            for word in words {
                *count.entry(word).or_default() += 1;
            }
            for word in count.keys() {
                *holders.entry(word.clone()).or_default() += 1;
            }
            counts.push(count);
        }
        let total = counts.len() as f64;
        let mean = lengths.iter().sum::<f64>() / total.max(1.0);
        let weights = holders
            .into_iter()
            .map(|(word, held)| {
                let held = f64::from(held);
                (word, ((total - held + 0.5) / (held + 0.5) + 1.0).ln())
            })
            .collect();
        Self {
            counts,
            lengths,
            mean_length: if mean > 0.0 { mean } else { 1.0 },
            weights,
        }
    }

    /// Whether any document holds the term.
    pub fn holds(&self, term: &str) -> bool {
        self.weights.contains_key(term)
    }

    /// Documents with a positive score, best first. Equal scores keep the
    /// order the documents were given in.
    pub fn rank(&self, query: &[String]) -> Vec<(usize, f64)> {
        let mut ranked: Vec<(usize, f64)> = self
            .counts
            .iter()
            .zip(&self.lengths)
            .enumerate()
            .filter_map(|(position, (count, length))| {
                let score: f64 = query
                    .iter()
                    .filter_map(|term| {
                        let weight = self.weights.get(term)?;
                        let seen = f64::from(*count.get(term)?);
                        let spread = 1.0 - B + B * length / self.mean_length;
                        Some(weight * seen * (K1 + 1.0) / (seen + K1 * spread))
                    })
                    .sum();
                (score > 0.0).then_some((position, score))
            })
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        ranked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terms_drop_punctuation_short_words_and_stop_words() {
        assert_eq!(
            terms("The z-index of a Modal, in CSS: 50!"),
            ["index", "modal", "css", "50"]
        );
        assert!(terms("# - a !").is_empty());
    }

    #[test]
    fn the_rarer_term_and_the_shorter_row_rank_first() {
        let index = Index::new(
            [
                "dark glass panel with blur",
                "dark dashboard",
                "light dashboard with many dark dark dark accents and long text besides",
            ]
            .map(str::to_owned),
        );
        let ranked = index.rank(&terms("glass dark"));
        assert_eq!(ranked[0].0, 0);
        assert_eq!(ranked.len(), 3);
        assert!(index.rank(&terms("absent")).is_empty());
        assert!(index.holds("glass") && !index.holds("absent"));
    }

    #[test]
    fn equal_scores_keep_row_order() {
        let index = Index::new(["same words", "same words", "other"].map(str::to_owned));
        let ranked = index.rank(&terms("same"));
        assert_eq!(ranked.iter().map(|r| r.0).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(ranked[0].1, ranked[1].1);
    }
}
