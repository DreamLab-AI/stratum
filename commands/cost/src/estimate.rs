//! The arithmetic: whole numbers of sats, one rounding for each result,
//! and a refusal where a result does not fit in 64 bits.

use crate::card::{Card, Conversion, Fault, Item};

/// Which way a division rounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Round {
    Up,
    Down,
}

/// One line of a job with its prices worked out.
#[derive(Debug, PartialEq, Eq)]
pub struct Line {
    pub tier: String,
    pub unit: String,
    pub unit_sats: u64,
    pub estimated_units: u64,
    pub actual_units: Option<u64>,
    pub estimated_sats: u64,
    pub metered_sats: Option<u64>,
}

/// An estimate for a job, and its comparison with what was metered.
#[derive(Debug, PartialEq, Eq)]
pub struct Quote {
    pub lines: Vec<Line>,
    pub estimated_sats: u64,
    pub hold_sats: u64,
    pub hold_buffer_bps: u32,
    /// The hold restated in the card's second unit, when it declares one.
    pub hold_units: Option<u64>,
    pub metered_sats: Option<u64>,
    /// The part of the proposed hold that the metered cost did not use.
    pub unused_sats: Option<u64>,
    /// The metered cost above the proposed hold.
    pub additional_sats: Option<u64>,
    pub budget_sats: Option<u64>,
    pub within_budget: Option<bool>,
}

/// `value * numerator / denominator`, exactly, rounded once. The product
/// of two 64-bit numbers always fits in 128 bits, so only the result can
/// be too large, and then it is refused.
pub fn scale(value: u64, numerator: u64, denominator: u64, round: Round) -> Result<u64, Fault> {
    if numerator == 0 || denominator == 0 {
        return Err(Fault::new("a rate has a zero"));
    }
    let product = u128::from(value) * u128::from(numerator);
    let divisor = u128::from(denominator);
    let result = match round {
        Round::Up => product.div_ceil(divisor),
        Round::Down => product / divisor,
    };
    u64::try_from(result).map_err(|_| Fault::new("an amount does not fit in 64 bits"))
}

impl Conversion {
    /// The fewest whole units that are worth at least `sats`: rounded up.
    pub fn units_for(&self, sats: u64) -> Result<u64, Fault> {
        scale(sats, self.units, self.sats, Round::Up)
    }

    /// The most whole sats that `units` are worth: rounded down.
    pub fn sats_for(&self, units: u64) -> Result<u64, Fault> {
        scale(units, self.sats, self.units, Round::Down)
    }
}

impl Card {
    /// The card's conversion, or the reason there is none to use.
    pub fn conversion(&self) -> Result<&Conversion, Fault> {
        self.conversion
            .as_ref()
            .ok_or_else(|| Fault::new("the card declares no conversion"))
    }

    /// Price a job. The hold is worked out once, on the whole estimate.
    pub fn quote(&self, items: Vec<Item>, budget_sats: Option<u64>) -> Result<Quote, Fault> {
        let metered = match items.first() {
            Some(first) => first.actual.is_some(),
            None => return Err(Fault::new("the job has no line")),
        };
        let mut estimated_sats = 0u64;
        let mut metered_total = 0u64;
        let mut lines = Vec::with_capacity(items.len());
        for item in items {
            if item.actual.is_some() != metered {
                return Err(Fault::new(
                    "give metered units for every line of the job or for none",
                ));
            }
            let tier = self
                .tiers
                .get(&item.tier)
                .ok_or_else(|| Fault(format!("the card has no tier named {}", item.tier)))?;
            let unit_sats = self
                .base_sats
                .checked_mul(tier.multiplier)
                .ok_or_else(|| Fault::new("a unit's price does not fit in 64 bits"))?;
            let cost = |units: u64| {
                unit_sats
                    .checked_mul(units)
                    .ok_or_else(|| Fault::new("a line's cost does not fit in 64 bits"))
            };
            let planned = cost(item.units)?;
            let used = item.actual.map(cost).transpose()?;
            estimated_sats = estimated_sats
                .checked_add(planned)
                .ok_or_else(|| Fault::new("the estimate does not fit in 64 bits"))?;
            metered_total = metered_total
                .checked_add(used.unwrap_or(0))
                .ok_or_else(|| Fault::new("the metered cost does not fit in 64 bits"))?;
            lines.push(Line {
                tier: item.tier,
                unit: tier.unit.clone(),
                unit_sats,
                estimated_units: item.units,
                actual_units: item.actual,
                estimated_sats: planned,
                metered_sats: used,
            });
        }
        let hold_sats = scale(
            estimated_sats,
            10_000 + u64::from(self.hold_buffer_bps),
            10_000,
            Round::Up,
        )
        .map_err(|_| Fault::new("the hold does not fit in 64 bits"))?;
        let hold_units = self
            .conversion
            .as_ref()
            .map(|rate| rate.units_for(hold_sats))
            .transpose()
            .map_err(|_| {
                Fault::new("the hold in the card's second unit does not fit in 64 bits")
            })?;
        let metered_sats = metered.then_some(metered_total);
        Ok(Quote {
            lines,
            estimated_sats,
            hold_sats,
            hold_buffer_bps: self.hold_buffer_bps,
            hold_units,
            metered_sats,
            unused_sats: metered_sats.map(|used| hold_sats.saturating_sub(used)),
            additional_sats: metered_sats.map(|used| used.saturating_sub(hold_sats)),
            budget_sats,
            within_budget: budget_sats.map(|cap| hold_sats.max(metered_total) <= cap),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX: u64 = u64::MAX;

    fn card(base: u64, bps: u32, multiplier: u64, rate: Option<(u64, u64)>) -> Card {
        let conversion = rate.map_or_else(String::new, |(units, sats)| {
            format!(r#","conversion":{{"unit":"credit","units":{units},"sats":{sats}}}"#)
        });
        let text = format!(
            r#"{{"revision":"t","base_sats":{base},"hold_buffer_bps":{bps},
            "tiers":{{"a":{{"unit":"call","multiplier":{multiplier}}}}}{conversion}}}"#
        );
        Card::parse(text.as_bytes()).unwrap()
    }

    fn item(units: u64, actual: Option<u64>) -> Item {
        Item {
            tier: "a".to_owned(),
            units,
            actual,
        }
    }

    fn fault<T: std::fmt::Debug>(result: Result<T, Fault>) -> String {
        result.unwrap_err().0
    }

    #[test]
    fn scale_rounds_once_in_the_direction_asked() {
        assert_eq!(scale(1, 3, 2, Round::Up), Ok(2));
        assert_eq!(scale(1, 3, 2, Round::Down), Ok(1));
        assert_eq!(scale(4, 3, 2, Round::Up), Ok(6));
        assert_eq!(scale(4, 3, 2, Round::Down), Ok(6));
        assert_eq!(scale(0, 3, 2, Round::Up), Ok(0));
        assert_eq!(scale(1, 1, MAX, Round::Up), Ok(1));
        assert_eq!(scale(1, 1, MAX, Round::Down), Ok(0));
    }

    #[test]
    fn scale_is_exact_at_the_top_and_refuses_beyond_it() {
        assert_eq!(scale(MAX, 2, 2, Round::Up), Ok(MAX));
        assert_eq!(scale(MAX, MAX, MAX, Round::Down), Ok(MAX));
        assert_eq!(scale(MAX, MAX - 1, MAX, Round::Up), Ok(MAX - 1));
        assert_eq!(scale(MAX - 1, MAX, MAX - 1, Round::Down), Ok(MAX));
        assert_eq!(
            fault(scale(MAX, 2, 1, Round::Up)),
            "an amount does not fit in 64 bits"
        );
        assert_eq!(
            fault(scale(MAX, MAX, MAX - 1, Round::Down)),
            "an amount does not fit in 64 bits"
        );
        assert_eq!(fault(scale(3, 1, 0, Round::Down)), "a rate has a zero");
        assert_eq!(fault(scale(3, 0, 1, Round::Up)), "a rate has a zero");
    }

    /// Every pair of small rates and every small amount: the two
    /// conversions are the tightest whole numbers on their side, so the
    /// holder of the second unit bears each rounding and never gains one.
    #[test]
    fn conversions_round_against_the_holder_of_the_second_unit() {
        for units in 1..=12u64 {
            for sats in 1..=12u64 {
                let rate = Conversion {
                    unit: "credit".to_owned(),
                    units,
                    sats,
                };
                for amount in 0..=60u64 {
                    let needed = rate.units_for(amount).unwrap();
                    // Enough: those units are worth at least the amount.
                    assert!(rate.sats_for(needed).unwrap() >= amount);
                    assert!(
                        u128::from(needed) * u128::from(sats)
                            >= u128::from(amount) * u128::from(units)
                    );
                    // And no more than enough: one unit fewer falls short.
                    if needed > 0 {
                        assert!(
                            u128::from(needed - 1) * u128::from(sats)
                                < u128::from(amount) * u128::from(units)
                        );
                    }
                    let worth = rate.sats_for(amount).unwrap();
                    assert!(
                        u128::from(worth) * u128::from(units)
                            <= u128::from(amount) * u128::from(sats)
                    );
                    assert!(
                        u128::from(worth + 1) * u128::from(units)
                            > u128::from(amount) * u128::from(sats)
                    );
                    // Units to sats and back never returns more units than were put in.
                    assert!(rate.units_for(worth).unwrap() <= amount);
                }
            }
        }
    }

    #[test]
    fn the_hold_is_rounded_up_once_for_the_whole_job() {
        let one = card(1, 1, 1, None);
        // Two lines of 1 sat with a buffer of one basis point: 2.0002,
        // rounded up once to 3. Rounding each line would have made 4.
        let quote = one.quote(vec![item(1, None), item(1, None)], None).unwrap();
        assert_eq!((quote.estimated_sats, quote.hold_sats), (2, 3));
        assert_eq!(
            one.quote(vec![item(10_000, None)], None).unwrap().hold_sats,
            10_001
        );
        assert_eq!(
            one.quote(vec![item(9_999, None)], None).unwrap().hold_sats,
            10_000
        );
        assert_eq!(one.quote(vec![item(0, None)], None).unwrap().hold_sats, 0);
        let none = card(7, 0, 3, None);
        let quote = none.quote(vec![item(5, None)], None).unwrap();
        assert_eq!((quote.lines[0].unit_sats, quote.hold_sats), (21, 105));
        assert_eq!(quote.hold_units, None);
    }

    #[test]
    fn metered_units_are_compared_with_the_hold() {
        let c = card(10, 2_000, 100, Some((3, 2)));
        let under = c.quote(vec![item(20, Some(18))], None).unwrap();
        assert_eq!(under.estimated_sats, 20_000);
        assert_eq!(under.hold_sats, 24_000);
        assert_eq!(under.hold_units, Some(36_000));
        assert_eq!(under.metered_sats, Some(18_000));
        assert_eq!(under.unused_sats, Some(6_000));
        assert_eq!(under.additional_sats, Some(0));
        assert_eq!(under.within_budget, None);
        let over = c.quote(vec![item(2, Some(3))], Some(2_500)).unwrap();
        assert_eq!(over.hold_sats, 2_400);
        assert_eq!(over.unused_sats, Some(0));
        assert_eq!(over.additional_sats, Some(600));
        assert_eq!(over.within_budget, Some(false));
        let planned = c.quote(vec![item(2, None)], Some(2_400)).unwrap();
        assert_eq!(planned.metered_sats, None);
        assert_eq!(planned.unused_sats, None);
        assert_eq!(planned.additional_sats, None);
        assert_eq!(planned.within_budget, Some(true));
        assert_eq!(
            c.quote(vec![item(2, None)], Some(2_399))
                .unwrap()
                .within_budget,
            Some(false)
        );
        let zero = c.quote(vec![item(2, Some(0))], Some(2_400)).unwrap();
        assert_eq!(zero.metered_sats, Some(0));
        assert_eq!(zero.unused_sats, Some(2_400));
    }

    #[test]
    fn a_job_is_whole_or_refused() {
        let c = card(1, 0, 1, None);
        assert_eq!(fault(c.quote(vec![], None)), "the job has no line");
        for mixed in [
            vec![item(1, Some(0)), item(1, None)],
            vec![item(1, None), item(1, Some(0))],
        ] {
            assert_eq!(
                fault(c.quote(mixed, None)),
                "give metered units for every line of the job or for none"
            );
        }
        let stray = Item {
            tier: "b".to_owned(),
            units: 1,
            actual: None,
        };
        assert_eq!(
            fault(c.quote(vec![stray], None)),
            "the card has no tier named b"
        );
    }

    #[test]
    fn every_overflow_is_refused_and_named() {
        assert_eq!(
            fault(card(MAX, 0, 2, None).quote(vec![item(0, None)], None)),
            "a unit's price does not fit in 64 bits"
        );
        assert_eq!(
            fault(card(2, 0, 1, None).quote(vec![item(MAX, None)], None)),
            "a line's cost does not fit in 64 bits"
        );
        assert_eq!(
            fault(card(1, 0, 1, None).quote(vec![item(1, Some(MAX)), item(1, Some(1))], None)),
            "the metered cost does not fit in 64 bits"
        );
        assert_eq!(
            fault(card(1, 0, 1, None).quote(vec![item(MAX, None), item(1, None)], None)),
            "the estimate does not fit in 64 bits"
        );
        assert_eq!(
            fault(card(1, 1, 1, None).quote(vec![item(MAX, None)], None)),
            "the hold does not fit in 64 bits"
        );
        assert_eq!(
            fault(card(1, 0, 1, Some((2, 1))).quote(vec![item(MAX, None)], None)),
            "the hold in the card's second unit does not fit in 64 bits"
        );
        // The largest values that do fit.
        let top = card(1, 0, 1, Some((1, 1)));
        let quote = top.quote(vec![item(MAX, Some(MAX))], Some(MAX)).unwrap();
        assert_eq!((quote.hold_sats, quote.hold_units), (MAX, Some(MAX)));
        assert_eq!(quote.within_budget, Some(true));
        let widest = card(1, u32::MAX, 1, None);
        assert_eq!(
            widest
                .quote(vec![item(10_000, None)], None)
                .unwrap()
                .hold_sats,
            10_000 + u64::from(u32::MAX)
        );
    }

    #[test]
    fn a_card_without_a_conversion_converts_nothing() {
        let plain = card(1, 0, 1, None);
        assert_eq!(
            fault(plain.conversion().map(|_| ())),
            "the card declares no conversion"
        );
        let rate = card(1, 0, 1, Some((10, 1)));
        let rate = rate.conversion().unwrap();
        assert_eq!(rate.units_for(100), Ok(1_000));
        assert_eq!(rate.sats_for(75_003), Ok(7_500));
        assert_eq!(
            fault(rate.units_for(MAX)),
            "an amount does not fit in 64 bits"
        );
        assert_eq!(rate.sats_for(MAX), Ok(MAX / 10));
    }
}
