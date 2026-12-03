//! A validated deposit or withdrawal amount.

use std::fmt;

use rust_decimal::Decimal;

/// A deposit or withdrawal amount: strictly positive, with at most
/// [`Amount::MAX_DECIMALS`] decimal places.
///
/// It is validated once, where the input enters the system (e.g. the CSV
/// reader), so the engine can never receive a bad amount.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Amount(Decimal);

impl Amount {
    pub const MAX_DECIMALS: u32 = 4;

    /// Trailing zeros don't count as decimal places: `1.00000` is accepted,
    /// `1.00001` is not. The value is kept as given, so `1.0` displays as
    /// `1.0`.
    pub fn new(value: Decimal) -> Result<Self, AmountError> {
        if value <= Decimal::ZERO {
            return Err(AmountError::NotPositive(value));
        }
        if value.normalize().scale() > Self::MAX_DECIMALS {
            return Err(AmountError::TooManyDecimals(value));
        }
        Ok(Self(value))
    }

    pub const fn value(self) -> Decimal {
        self.0
    }
}

impl TryFrom<Decimal> for Amount {
    type Error = AmountError;

    fn try_from(value: Decimal) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl fmt::Display for Amount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmountError {
    /// Zero or negative.
    NotPositive(Decimal),
    /// More than `Amount::MAX_DECIMALS` significant decimal places.
    TooManyDecimals(Decimal),
}

impl fmt::Display for AmountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AmountError::NotPositive(value) => {
                write!(f, "amount must be positive, got {value}")
            }
            AmountError::TooManyDecimals(value) => write!(
                f,
                "amount has more than {} decimal places: {value}",
                Amount::MAX_DECIMALS
            ),
        }
    }
}

impl std::error::Error for AmountError {}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::*;

    fn amount(s: &str) -> Result<Amount, AmountError> {
        Amount::new(Decimal::from_str(s).unwrap())
    }

    #[test]
    fn positive_amounts_with_up_to_four_decimals_are_accepted() {
        for s in [
            "1",
            "0.0001",
            "2.5",
            "1.2345",
            "1.00000",
            "79228162514264337593543950335",
        ] {
            let accepted = amount(s).unwrap_or_else(|err| panic!("{s}: {err}"));
            assert_eq!(accepted.to_string(), s, "the value is kept as given");
        }
    }

    #[test]
    fn zero_and_negative_amounts_are_rejected() {
        for s in ["0", "0.0000", "-0.0001", "-1.0"] {
            assert!(matches!(amount(s), Err(AmountError::NotPositive(_))), "{s}");
        }
    }

    #[test]
    fn more_than_four_decimals_is_rejected() {
        for s in ["1.00001", "0.00005", "2.99995"] {
            assert!(
                matches!(amount(s), Err(AmountError::TooManyDecimals(_))),
                "{s}"
            );
        }
    }
}
