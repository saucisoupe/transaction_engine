//! CSV input parsing: streams transactions from a file, one record at a time,
//! without loading the whole input into memory.

use std::fmt;
use std::fs::File;

use rust_decimal::Decimal;
use serde::Deserialize;

use txn_engine::{Amount, AmountError, ClientId, Transaction, TransactionId};

/// Raw CSV row, exactly as it appears in the file.
#[derive(Debug, Deserialize)]
struct CsvRecord {
    #[serde(rename = "type")]
    kind: CsvType,
    client: u16,
    tx: u32,
    /// Optional so rows with an empty or missing amount column still parse.
    /// Parsed from the raw text so the value never goes through a float.
    #[serde(default, with = "rust_decimal::serde::str_option")]
    amount: Option<Decimal>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum CsvType {
    Deposit,
    Withdrawal,
    Dispute,
    Resolve,
    Chargeback,
}

impl CsvType {
    fn name(self) -> &'static str {
        match self {
            CsvType::Deposit => "deposit",
            CsvType::Withdrawal => "withdrawal",
            CsvType::Dispute => "dispute",
            CsvType::Resolve => "resolve",
            CsvType::Chargeback => "chargeback",
        }
    }
}

#[derive(Debug)]
pub enum ParseError {
    /// The row is not valid CSV or a field has the wrong type.
    Csv(csv::Error),
    /// A deposit or withdrawal without an amount.
    MissingAmount { tx: TransactionId },
    /// A deposit or withdrawal amount that isn't strictly positive or has
    /// more than 4 decimal places.
    InvalidAmount {
        tx: TransactionId,
        error: AmountError,
    },
    /// A dispute, resolve or chargeback with an amount. These rows refer to
    /// an existing deposit, so an amount means the row is malformed.
    UnexpectedAmount {
        tx: TransactionId,
        kind: &'static str,
    },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Csv(err) => write!(f, "{err}"),
            ParseError::MissingAmount { tx } => write!(f, "tx {tx}: missing amount"),
            ParseError::InvalidAmount { tx, error } => write!(f, "tx {tx}: {error}"),
            ParseError::UnexpectedAmount { tx, kind } => {
                write!(f, "tx {tx}: unexpected amount on a {kind}")
            }
        }
    }
}

impl std::error::Error for ParseError {}

impl From<csv::Error> for ParseError {
    fn from(err: csv::Error) -> Self {
        ParseError::Csv(err)
    }
}

impl TryFrom<CsvRecord> for Transaction {
    type Error = ParseError;

    fn try_from(record: CsvRecord) -> Result<Self, Self::Error> {
        let CsvRecord {
            kind,
            client,
            tx,
            amount,
        } = record;
        let client = ClientId::new(client);
        let tx = TransactionId::new(tx);
        let required = || {
            let amount = amount.ok_or(ParseError::MissingAmount { tx })?;
            Amount::new(amount).map_err(|error| ParseError::InvalidAmount { tx, error })
        };
        let none = || match amount {
            Some(_) => Err(ParseError::UnexpectedAmount {
                tx,
                kind: kind.name(),
            }),
            None => Ok(()),
        };

        Ok(match kind {
            CsvType::Deposit => Transaction::Deposit {
                client,
                tx,
                amount: required()?,
            },
            CsvType::Withdrawal => Transaction::Withdrawal {
                client,
                tx,
                amount: required()?,
            },
            CsvType::Dispute => {
                none()?;
                Transaction::Dispute { client, tx }
            }
            CsvType::Resolve => {
                none()?;
                Transaction::Resolve { client, tx }
            }
            CsvType::Chargeback => {
                none()?;
                Transaction::Chargeback { client, tx }
            }
        })
    }
}

/// The input can't be used at all: nothing is processed.
#[derive(Debug)]
pub enum InputError {
    /// The header can't be read (e.g. the path is a directory, or the
    /// content isn't text).
    Unreadable(csv::Error),
    /// The header lacks columns every row needs.
    MissingColumns(Vec<&'static str>),
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InputError::Unreadable(err) => write!(f, "cannot read the CSV header: {err}"),
            InputError::MissingColumns(columns) => {
                write!(
                    f,
                    "missing column(s) in the CSV header: {}",
                    columns.join(", ")
                )
            }
        }
    }
}

impl std::error::Error for InputError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            InputError::Unreadable(err) => Some(err),
            InputError::MissingColumns(_) => None,
        }
    }
}

/// Columns every row needs. `amount` is not listed: a file holding only
/// disputes, resolves and chargebacks is valid without it.
const REQUIRED_COLUMNS: [&str; 3] = ["type", "client", "tx"];

/// Checks the header of `file`, then returns a lazy iterator over its
/// transactions.
///
/// The header is read up front: if it can't be read or lacks a required
/// column, the whole input is refused with an `InputError`, instead of
/// reporting the same error on every row.
///
/// Reads are buffered: `csv::Reader` keeps its own internal buffer, so the
/// file is pulled in chunks as the iterator advances (no extra `BufReader`
/// needed). Each item is a `Result`, so a malformed row yields an error
/// without ending the stream.
pub fn read_transactions(
    file: File,
) -> Result<impl Iterator<Item = Result<Transaction, ParseError>>, InputError> {
    let mut reader = csv::ReaderBuilder::new()
        // The input has spaces after commas: "deposit, 1, 1, 1.0".
        .trim(csv::Trim::All)
        // Allow rows with fewer columns (e.g. no trailing amount).
        .flexible(true)
        .from_reader(file);

    let headers = reader.headers().map_err(InputError::Unreadable)?;
    let missing: Vec<&'static str> = REQUIRED_COLUMNS
        .into_iter()
        .filter(|column| !headers.iter().any(|header| header == *column))
        .collect();
    if !missing.is_empty() {
        return Err(InputError::MissingColumns(missing));
    }

    Ok(reader
        .into_deserialize::<CsvRecord>()
        .map(|record| Transaction::try_from(record?)))
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::PathBuf;
    use std::str::FromStr;

    use super::*;

    /// `read_transactions` takes a `File`, so each test writes its input to
    /// a temporary file (removed on drop).
    struct TempCsv(PathBuf);

    impl TempCsv {
        fn new(name: &str, content: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("txn-csv-{}-{name}.csv", std::process::id()));
            File::create(&path)
                .unwrap()
                .write_all(content.as_bytes())
                .unwrap();
            Self(path)
        }

        fn read(&self) -> Vec<Result<Transaction, ParseError>> {
            read_transactions(File::open(&self.0).unwrap())
                .unwrap()
                .collect()
        }
    }

    impl Drop for TempCsv {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn ids(client: u16, tx: u32) -> (ClientId, TransactionId) {
        (ClientId::new(client), TransactionId::new(tx))
    }

    #[test]
    fn parses_every_type_with_whitespace() {
        let csv = TempCsv::new(
            "types",
            "type, client, tx, amount\n\
             deposit, 1, 1, 1.5\n\
             withdrawal, 1, 2, 0.25\n\
             dispute, 1, 1,\n\
             resolve, 1, 1\n\
             chargeback, 2, 3, \n",
        );
        let rows: Vec<_> = csv.read().into_iter().map(Result::unwrap).collect();
        let (c1, t1) = ids(1, 1);
        assert_eq!(
            rows,
            vec![
                Transaction::Deposit {
                    client: c1,
                    tx: t1,
                    amount: Amount::new(Decimal::from_str("1.5").unwrap()).unwrap()
                },
                Transaction::Withdrawal {
                    client: c1,
                    tx: TransactionId::new(2),
                    amount: Amount::new(Decimal::from_str("0.25").unwrap()).unwrap()
                },
                Transaction::Dispute { client: c1, tx: t1 },
                Transaction::Resolve { client: c1, tx: t1 },
                Transaction::Chargeback {
                    client: ClientId::new(2),
                    tx: TransactionId::new(3)
                },
            ]
        );
    }

    #[test]
    fn amount_is_parsed_from_text_not_float() {
        let csv = TempCsv::new("exact", "type, client, tx, amount\ndeposit, 1, 1, 1.0\n");
        let Ok(Transaction::Deposit { amount, .. }) = &csv.read()[0] else {
            panic!("expected a deposit");
        };
        // A float round-trip would print "1" (scale lost).
        assert_eq!(amount.to_string(), "1.0");
    }

    #[test]
    fn deposit_or_withdrawal_without_amount_is_an_error() {
        let csv = TempCsv::new(
            "missing",
            "type, client, tx, amount\ndeposit, 1, 1,\nwithdrawal, 1, 2\n",
        );
        for row in csv.read() {
            assert!(matches!(row, Err(ParseError::MissingAmount { .. })));
        }
    }

    #[test]
    fn invalid_deposit_or_withdrawal_amount_is_an_error() {
        let csv = TempCsv::new(
            "invalid-amount",
            "type, client, tx, amount\n\
             deposit, 1, 1, 0\n\
             withdrawal, 1, 2, -1.0\n\
             deposit, 1, 3, 1.00001\n",
        );
        let errors: Vec<_> = csv
            .read()
            .into_iter()
            .map(|row| match row {
                Err(ParseError::InvalidAmount { error, .. }) => error,
                other => panic!("expected InvalidAmount, got {other:?}"),
            })
            .collect();
        assert!(matches!(
            errors[..],
            [
                AmountError::NotPositive(_),
                AmountError::NotPositive(_),
                AmountError::TooManyDecimals(_)
            ]
        ));
    }

    #[test]
    fn dispute_resolve_or_chargeback_with_amount_is_an_error() {
        // Even 0 counts as an amount. Empty amounts are accepted, see
        // `parses_every_type_with_whitespace`.
        let csv = TempCsv::new(
            "unexpected",
            "type, client, tx, amount\n\
             dispute, 1, 1, 5.0\n\
             resolve, 1, 1, 0\n\
             chargeback, 1, 1, 1.0\n",
        );
        let kinds: Vec<_> = csv
            .read()
            .into_iter()
            .map(|row| match row {
                Err(ParseError::UnexpectedAmount { tx, kind }) => {
                    assert_eq!(tx, TransactionId::new(1));
                    kind
                }
                other => panic!("expected UnexpectedAmount, got {other:?}"),
            })
            .collect();
        assert_eq!(kinds, ["dispute", "resolve", "chargeback"]);
    }

    #[test]
    fn invalid_row_is_an_error_and_reading_continues() {
        let csv = TempCsv::new(
            "invalid",
            "type, client, tx, amount\nbogus, 1, 1, 1.0\ndeposit, x, 2, 1.0\ndeposit, 1, 3, 1.0\n",
        );
        let rows = csv.read();
        assert_eq!(rows.len(), 3);
        assert!(matches!(rows[0], Err(ParseError::Csv(_))));
        assert!(matches!(rows[1], Err(ParseError::Csv(_))));
        assert!(rows[2].is_ok());
    }
}
