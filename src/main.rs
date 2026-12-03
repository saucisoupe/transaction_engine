use std::env;
use std::fs::File;
use std::io;
use std::process::ExitCode;

use txn_csv::{read_transactions, write_clients};
use txn_engine::store::ClientStore;
use txn_engine::{Engine, EngineError};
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

    for record in read_transactions(file) {
        match record {
            Ok(transaction) => {
                match engine.process(transaction) {
                    Ok(()) => {}
                    // The store itself failed: its state is no longer
                    // trustworthy, so stop instead of skipping the row.
                    Err(err @ EngineError::Storage(_)) => {
                        eprintln!("error: {err}");
                        return ExitCode::FAILURE;
                    }
                    Err(err) => eprintln!("ignoring transaction: {err}"),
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
