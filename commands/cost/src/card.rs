//! The rate card and the job file: their shapes and their limits.

use std::{collections::BTreeMap, fmt, marker::PhantomData};

use serde::{
    de::{value::MapAccessDeserializer, Error as _, MapAccess, Visitor},
    Deserialize, Deserializer,
};

/// The longest revision, tier name or unit label, in bytes of UTF-8.
pub const LABEL_LIMIT: usize = 128;

/// Why a card, a job or a calculation was refused. The sentence may quote
/// the input, so it is escaped where it is printed.
#[derive(Debug, PartialEq, Eq)]
pub struct Fault(pub String);

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Fault {
    pub fn new(reason: &str) -> Self {
        Self(reason.to_owned())
    }
}

/// A local rate card. Every amount is a whole number of sats.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    /// The reviewer's name for this version of the card.
    pub revision: String,
    /// The price that each tier multiplies.
    pub base_sats: u64,
    /// What the proposed hold adds to the estimate, in basis points.
    pub hold_buffer_bps: u32,
    /// The tiers, by name.
    #[serde(deserialize_with = "unique_tiers")]
    pub tiers: BTreeMap<String, Tier>,
    /// An optional second unit that amounts of sats can be restated in.
    #[serde(default, deserialize_with = "optional_object")]
    pub conversion: Option<Conversion>,
}

/// One priced kind of work.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tier {
    /// What one billable unit is: a request, a minute, a frame.
    pub unit: String,
    /// One unit costs `base_sats` times this.
    pub multiplier: u64,
}

/// A second unit and its rate: `units` of it are worth `sats` sats.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Conversion {
    /// The label printed beside amounts in this unit.
    pub unit: String,
    /// The number of units in the rate.
    pub units: u64,
    /// The number of sats those units are worth.
    pub sats: u64,
}

/// One line of a job: planned units of a tier and, once measured, the
/// units that were metered.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub tier: String,
    pub units: u64,
    pub actual: Option<u64>,
}

/// A value that is read from a JSON object and from nothing else. The
/// derived readers would also take an array of the fields in order, which
/// is not a form this command documents.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Only<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Only<T> {
            type Value = T;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
                T::deserialize(MapAccessDeserializer::new(map))
            }
        }
        de.deserialize_map(Only(PhantomData)).map(Object)
    }
}

fn optional_object<'de, D: Deserializer<'de>>(de: D) -> Result<Option<Conversion>, D::Error> {
    Ok(Option::<Object<Conversion>>::deserialize(de)?.map(|found| found.0))
}

/// Read the tier table and refuse a name given twice: a second price must
/// never silently replace the reviewed one.
fn unique_tiers<'de, D: Deserializer<'de>>(de: D) -> Result<BTreeMap<String, Tier>, D::Error> {
    struct Tiers;
    impl<'de> Visitor<'de> for Tiers {
        type Value = BTreeMap<String, Tier>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a table of tiers, each name once")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut entries: M) -> Result<Self::Value, M::Error> {
            let mut tiers = BTreeMap::new();
            while let Some((name, tier)) = entries.next_entry::<String, Object<Tier>>()? {
                if tiers.insert(name, tier.0).is_some() {
                    return Err(M::Error::custom("a tier is named twice"));
                }
            }
            Ok(tiers)
        }
    }
    de.deserialize_map(Tiers)
}

/// A label is usable when it has something other than white space in it
/// and is no longer than the limit.
fn label(text: &str, what: &str) -> Result<(), Fault> {
    if text.trim().is_empty() {
        return Err(Fault(format!("{what} is empty")));
    }
    if text.len() > LABEL_LIMIT {
        return Err(Fault(format!("{what} is longer than {LABEL_LIMIT} bytes")));
    }
    Ok(())
}

impl Card {
    /// Parse a card and check what the types cannot say.
    pub fn parse(bytes: &[u8]) -> Result<Self, Fault> {
        let Object(card): Object<Card> =
            serde_json::from_slice(bytes).map_err(|e| Fault(format!("not a rate card: {e}")))?;
        label(&card.revision, "the revision")?;
        if card.base_sats == 0 {
            return Err(Fault::new("base_sats is zero"));
        }
        if card.tiers.is_empty() {
            return Err(Fault::new("the card has no tier"));
        }
        for (name, tier) in &card.tiers {
            label(name, "a tier's name")?;
            label(&tier.unit, "a tier's unit")?;
            if tier.multiplier == 0 {
                return Err(Fault::new("a tier's multiplier is zero"));
            }
        }
        if let Some(conversion) = &card.conversion {
            label(&conversion.unit, "the conversion's unit")?;
            if conversion.units == 0 || conversion.sats == 0 {
                return Err(Fault::new("the conversion's rate has a zero"));
            }
        }
        Ok(card)
    }
}

/// Parse a job file: a JSON array of lines.
pub fn parse_job(bytes: &[u8]) -> Result<Vec<Item>, Fault> {
    let lines: Vec<Object<Item>> =
        serde_json::from_slice(bytes).map_err(|e| Fault(format!("not a job: {e}")))?;
    Ok(lines.into_iter().map(|line| line.0).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"{"revision":"r","base_sats":5,"hold_buffer_bps":0,
        "tiers":{"a":{"unit":"call","multiplier":1}}}"#;

    fn refused(card: &str) -> String {
        Card::parse(card.as_bytes())
            .err()
            .map(|f| f.0)
            .unwrap_or_default()
    }

    #[test]
    fn a_plain_card_parses_and_has_no_conversion() {
        let card = Card::parse(GOOD.as_bytes()).unwrap();
        assert!(card.conversion.is_none());
        assert_eq!(card.tiers["a"].multiplier, 1);
        let with_null = GOOD.replacen("\"tiers\"", "\"conversion\":null,\"tiers\"", 1);
        assert!(Card::parse(with_null.as_bytes())
            .unwrap()
            .conversion
            .is_none());
    }

    #[test]
    fn a_name_given_twice_is_refused_at_every_level() {
        let tier = GOOD.replacen(
            "\"a\":{",
            "\"a\":{\"unit\":\"call\",\"multiplier\":2},\"a\":{",
            1,
        );
        assert!(refused(&tier).contains("a tier is named twice"));
        let key = GOOD.replacen("\"base_sats\":5", "\"base_sats\":5,\"base_sats\":6", 1);
        assert!(refused(&key).contains("duplicate field `base_sats`"));
        let inner = GOOD.replacen("\"multiplier\":1", "\"multiplier\":1,\"multiplier\":1", 1);
        assert!(refused(&inner).contains("duplicate field `multiplier`"));
    }

    #[test]
    fn unknown_and_missing_keys_are_refused() {
        let extra = GOOD.replacen("\"base_sats\"", "\"note\":1,\"base_sats\"", 1);
        assert!(refused(&extra).contains("unknown field `note`"));
        let tier = GOOD.replacen("\"unit\"", "\"fee\":1,\"unit\"", 1);
        assert!(refused(&tier).contains("unknown field `fee`"));
        let rate = GOOD.replacen(
            "\"tiers\"",
            "\"conversion\":{\"unit\":\"credit\",\"units\":1,\"sats\":1,\"spread\":1},\"tiers\"",
            1,
        );
        assert!(refused(&rate).contains("unknown field `spread`"));
        for key in ["revision", "base_sats", "hold_buffer_bps", "tiers"] {
            let name = format!("\"{key}\"");
            let missing = GOOD.replacen(&name, "\"conversion\":null,\"x\"", 1);
            assert!(!refused(&missing).is_empty(), "{key}");
        }
        assert!(
            refused(r#"{"revision":"r","base_sats":5,"hold_buffer_bps":0}"#)
                .contains("missing field `tiers`")
        );
    }

    #[test]
    fn numbers_must_be_whole_unsigned_and_in_range() {
        for bad in [
            "-1",
            "1.0",
            "1e3",
            "\"5\"",
            "null",
            "18446744073709551616",
            "1e999",
        ] {
            let card = GOOD.replacen("\"base_sats\":5", &format!("\"base_sats\":{bad}"), 1);
            assert!(refused(&card).starts_with("not a rate card"), "{bad}");
        }
        let top = GOOD.replacen("\"base_sats\":5", "\"base_sats\":18446744073709551615", 1);
        assert_eq!(Card::parse(top.as_bytes()).unwrap().base_sats, u64::MAX);
        let bps = GOOD.replacen("\"hold_buffer_bps\":0", "\"hold_buffer_bps\":4294967295", 1);
        assert_eq!(
            Card::parse(bps.as_bytes()).unwrap().hold_buffer_bps,
            u32::MAX
        );
        let over = GOOD.replacen("\"hold_buffer_bps\":0", "\"hold_buffer_bps\":4294967296", 1);
        assert!(refused(&over).starts_with("not a rate card"));
    }

    #[test]
    fn zeroes_and_blank_or_long_labels_are_refused() {
        let zero = GOOD.replacen("\"base_sats\":5", "\"base_sats\":0", 1);
        assert_eq!(refused(&zero), "base_sats is zero");
        let flat = GOOD.replacen("\"multiplier\":1", "\"multiplier\":0", 1);
        assert_eq!(refused(&flat), "a tier's multiplier is zero");
        let blank = GOOD.replacen("\"revision\":\"r\"", "\"revision\":\" \\t\"", 1);
        assert_eq!(refused(&blank), "the revision is empty");
        let unit = GOOD.replacen("\"unit\":\"call\"", "\"unit\":\"\"", 1);
        assert_eq!(refused(&unit), "a tier's unit is empty");
        let name = GOOD.replacen("\"a\":", "\"\":", 1);
        assert_eq!(refused(&name), "a tier's name is empty");
        let none = GOOD.replacen("{\"a\":{\"unit\":\"call\",\"multiplier\":1}}", "{}", 1);
        assert_eq!(refused(&none), "the card has no tier");
        let exact = "x".repeat(LABEL_LIMIT);
        let fits = GOOD.replacen(
            "\"revision\":\"r\"",
            &format!("\"revision\":\"{exact}\""),
            1,
        );
        assert!(Card::parse(fits.as_bytes()).is_ok());
        let long = GOOD.replacen(
            "\"revision\":\"r\"",
            &format!("\"revision\":\"{exact}x\""),
            1,
        );
        assert_eq!(refused(&long), "the revision is longer than 128 bytes");
        for (rate, why) in [
            (
                r#"{"unit":"credit","units":0,"sats":1}"#,
                "the conversion's rate has a zero",
            ),
            (
                r#"{"unit":"credit","units":1,"sats":0}"#,
                "the conversion's rate has a zero",
            ),
            (
                r#"{"unit":"","units":1,"sats":1}"#,
                "the conversion's unit is empty",
            ),
        ] {
            let card = GOOD.replacen("\"tiers\"", &format!("\"conversion\":{rate},\"tiers\""), 1);
            assert_eq!(refused(&card), why);
        }
    }

    #[test]
    fn hostile_input_is_refused_without_a_panic() {
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        let nested = GOOD.replacen("\"tiers\":", &format!("\"tiers\":{deep},\"x\":"), 1);
        for bad in [
            String::new(),
            "{".to_owned(),
            GOOD[..GOOD.len() - 1].to_owned(),
            format!("{GOOD} {GOOD}"),
            format!("\u{feff}{GOOD}"),
            deep.clone(),
            nested,
            "\0".to_owned(),
            GOOD.replacen("\"r\"", "\"r\0\"", 1),
            "[]".to_owned(),
            "null".to_owned(),
        ] {
            assert!(Card::parse(bad.as_bytes()).is_err());
            assert!(parse_job(bad.as_bytes()).is_err() || bad == "[]");
        }
        assert!(Card::parse(&[0xff, 0xfe, b'{', b'}']).is_err());
        let mut bytes = GOOD.as_bytes().to_vec();
        bytes[13] = 0xff;
        assert!(Card::parse(&bytes).is_err());
    }

    #[test]
    fn only_objects_are_read_as_objects() {
        let card = r#"["r",5,0,{"a":{"unit":"call","multiplier":1}},null]"#;
        assert!(refused(card).contains("expected an object"));
        let tier = GOOD.replacen(r#"{"unit":"call","multiplier":1}"#, r#"["call",1]"#, 1);
        assert!(refused(&tier).contains("expected an object"));
        let rate = GOOD.replacen("\"tiers\"", r#""conversion":["credit",1,1],"tiers""#, 1);
        assert!(refused(&rate).contains("expected an object"));
        assert!(parse_job(br#"[["a",1,null]]"#).is_err());
    }

    #[test]
    fn a_job_is_an_array_of_known_keys() {
        let job = parse_job(br#"[{"tier":"a","units":1},{"tier":"a","units":2,"actual":null},{"tier":"b","units":0,"actual":3}]"#).unwrap();
        assert_eq!(job.len(), 3);
        assert_eq!(job[1].actual, None);
        assert_eq!(job[2].actual, Some(3));
        assert!(parse_job(br#"[{"tier":"a","units":1,"price":2}]"#).is_err());
        assert!(parse_job(br#"[{"tier":"a"}]"#).is_err());
        assert!(parse_job(br#"[{"tier":"a","units":-1}]"#).is_err());
        assert!(parse_job(br#"{"tier":"a","units":1}"#).is_err());
        assert!(parse_job(br#"[{"tier":"a","units":1,"units":1}]"#).is_err());
    }
}
