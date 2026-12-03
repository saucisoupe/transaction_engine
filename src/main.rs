use std::env;
use std::fs::File;
use std::io;
use std::process::ExitCode;

use txn_csv::{read_transactions, write_clients};
use txn_engine::store::ClientStore;
use txn_engine::{Engine, Outcome};
use txn_memstore::{InMemoryClientStore, InMemoryTransactionStore};

fn main() -> ExitCode {
    let Some(path) = env::args().nth(1) else {
        eprintln!("usage: transaction_engine <transactions.csv>");
        return ExitCode::FAILURE;
    };

    let file = match File::open(&path) {
        Ok(file) => file,
        Err(err) => {
            eprintln!("error: cannot open {path}: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut engine = Engine::new(
        InMemoryClientStore::default(),
        InMemoryTransactionStore::default(),
    );

    // An unreadable input or a header without the required columns is
    // refused as a whole, before any transaction is processed.
    let transactions = match read_transactions(file) {
        Ok(transactions) => transactions,
        Err(err) => {
            eprintln!("error: invalid input {path}: {err}");
            return ExitCode::FAILURE;
        }
    };

    for record in transactions {
        match record {
            Ok(transaction) => {
                match engine.process(transaction) {
                    Ok(Outcome::Applied(_)) => {}
                    Ok(Outcome::Rejected(reason)) => eprintln!("ignoring transaction: {reason}"),
                    // The store itself failed: its state is no longer
                    // trustworthy, so stop instead of skipping the row.
                    Err(err) => {
                        eprintln!("error: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            Err(err) => eprintln!("skipping invalid row: {err}"),
        }
    }

    if let Err(err) = write_clients(io::stdout().lock(), engine.clients().iter()) {
        eprintln!("error: cannot write output: {err}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
