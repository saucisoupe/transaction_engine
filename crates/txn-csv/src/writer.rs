//! CSV output: writes the final state of every client account.

use std::error::Error;
use std::fmt;
use std::io::Write;

use rust_decimal::{Decimal, RoundingStrategy};

use txn_engine::ClientId;
use txn_engine::store::Client;

/// Writes one CSV row per client to `out`: `client,available,held,total,locked`.
/// Amounts are always written with 4 decimal places.
///
/// `clients` yields `Result`s so a store that reads accounts lazily (e.g. a
/// database cursor) can report a failure; writing stops at the first one.
///
/// Writes are buffered: `csv::Writer` keeps its own internal buffer and
/// sends it to `out` in chunks, so no extra `BufWriter` is needed. The
/// buffer is flushed explicitly at the end so write errors are reported
/// instead of being lost on drop.
pub fn write_clients<W, E>(
    out: W,
    clients: impl IntoIterator<Item = Result<(ClientId, Client), E>>,
) -> Result<(), WriteError>
where
    W: Write,
    E: Error + Send + Sync + 'static,
{
    let mut writer = csv::Writer::from_writer(out);
    writer.write_record(["client", "available", "held", "total", "locked"])?;
    for entry in clients {
        let (id, client) = entry.map_err(|err| WriteError::Store(Box::new(err)))?;
        let total = client
            .total()
            .ok_or(WriteError::TotalOverflow { client: id })?;
        writer.write_record([
            id.to_string(),
            format_amount(client.available),
            format_amount(client.held),
            format_amount(total),
            client.locked.to_string(),
        ])?;
    }
    writer.flush().map_err(csv::Error::from)?;
    Ok(())
}

#[derive(Debug)]
pub enum WriteError {
    /// Writing the CSV failed (e.g. stdout closed).
    Csv(csv::Error),
    /// Reading the accounts from the store failed.
    Store(Box<dyn Error + Send + Sync>),
    /// An account's `available + held` overflows. The engine never saves
    /// such an account, so this means the store holds data it didn't write.
    TotalOverflow { client: ClientId },
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteError::Csv(err) => write!(f, "{err}"),
            WriteError::Store(err) => write!(f, "cannot read accounts: {err}"),
            WriteError::TotalOverflow { client } => {
                write!(f, "client {client}: total balance overflows")
            }
        }
    }
}

impl Error for WriteError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            WriteError::Csv(err) => Some(err),
            WriteError::Store(err) => Some(err.as_ref()),
            WriteError::TotalOverflow { .. } => None,
        }
    }
}

impl From<csv::Error> for WriteError {
    fn from(err: csv::Error) -> Self {
        WriteError::Csv(err)
    }
}

/// Formats an amount with exactly 4 decimal places (e.g. `1.5` -> `1.5000`).
///
/// Pads the digits by hand: `format!("{amount:.4}")` panics on very large
/// values (rust_decimal formats precision into a fixed-size buffer).
/// Inputs have at most 4 decimals, so the truncation never changes a value.
fn format_amount(amount: Decimal) -> String {
    let text = amount
        .round_dp_with_strategy(4, RoundingStrategy::ToZero)
        .to_string();
    let (integer, fraction) = text.split_once('.').unwrap_or((&text, ""));
    format!("{integer}.{fraction:0<4}")
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::str::FromStr;

    use super::*;

    fn client(available: &str, held: &str, locked: bool) -> Client {
        Client {
            available: Decimal::from_str(available).unwrap(),
            held: Decimal::from_str(held).unwrap(),
            locked,
        }
    }

    fn write(clients: Vec<Result<(ClientId, Client), io::Error>>) -> Result<String, WriteError> {
        let mut out = Vec::new();
        write_clients(&mut out, clients)?;
        Ok(String::from_utf8(out).unwrap())
    }

    #[test]
    fn writes_header_and_rows_with_four_decimals() {
        let output = write(vec![
            Ok((ClientId::new(1), client("1.5", "0", false))),
            Ok((ClientId::new(2), client("-2", "3.25", true))),
        ])
        .unwrap();
        assert_eq!(
            output,
            "client,available,held,total,locked\n\
             1,1.5000,0.0000,1.5000,false\n\
             2,-2.0000,3.2500,1.2500,true\n"
        );
    }

    #[test]
    fn no_clients_writes_only_the_header() {
        assert_eq!(
            write(vec![]).unwrap(),
            "client,available,held,total,locked\n"
        );
    }

    #[test]
    fn store_error_stops_writing() {
        let err = write(vec![
            Ok((ClientId::new(1), client("1", "0", false))),
            Err(io::Error::other("cursor lost")),
        ])
        .unwrap_err();
        assert!(matches!(err, WriteError::Store(_)), "{err}");
    }
}
