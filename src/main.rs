use std::env;
use std::fs::File;
use std::io::{self, BufWriter, Write};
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

    // Rust's stderr is unbuffered: every `eprintln!` is a separate system
    // call, and a big input can produce millions of error lines. They go
    // through a buffer instead, flushed when processing ends. A failure to
    // write a log line is ignored: it must not stop processing.
    let mut log = BufWriter::new(io::stderr().lock());

    for record in transactions {
        match record {
            Ok(transaction) => {
                match engine.process(transaction) {
                    Ok(Outcome::Applied(_)) => {}
                    Ok(Outcome::Rejected(reason)) => {
                        let _ = writeln!(log, "ignoring transaction: {reason}");
                    }
                    // The store itself failed: its state is no longer
                    // trustworthy, so stop instead of skipping the row.
                    Err(err) => {
                        let _ = writeln!(log, "error: {err}");
                        let _ = log.flush();
                        return ExitCode::FAILURE;
                    }
                }
            }
            Err(err) => {
                let _ = writeln!(log, "skipping invalid row: {err}");
            }
        }
    }
    let _ = log.flush();
    drop(log);

    if let Err(err) = write_clients(io::stdout().lock(), engine.clients().iter()) {
        eprintln!("error: cannot write output: {err}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
