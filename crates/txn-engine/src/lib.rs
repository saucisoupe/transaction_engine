//! Transaction engine: domain types and transaction processing.
//!
//! Knows nothing about CSV or any other I/O format: transactions come in as
//! `Transaction` values.
//!
//! The rules are a pure function, [`decide`] (see the `decide` module for
//! the load/decide/write steps). [`Engine`] runs them against the store
//! traits; an application with its own storage can call [`decide`] directly
//! and write the [`Effects`] in a single database transaction.

mod amount;
mod decide;
pub mod store;

use std::fmt;

pub use amount::{Amount, AmountError};
pub use decide::{Effects, Needs, Rejection, TransactionChange, View, decide, needs};
use store::{ClientStore, TransactionStore};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClientId(u16);

impl ClientId {
    pub const fn new(id: u16) -> Self {
        Self(id)
    }
}

impl fmt::Display for ClientId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TransactionId(u32);

impl TransactionId {
    pub const fn new(id: u32) -> Self {
        Self(id)
    }
}

impl fmt::Display for TransactionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transaction {
    Deposit {
        client: ClientId,
        tx: TransactionId,
        amount: Amount,
    },
    Withdrawal {
        client: ClientId,
        tx: TransactionId,
        amount: Amount,
    },
    Dispute {
        client: ClientId,
        tx: TransactionId,
    },
    Resolve {
        client: ClientId,
        tx: TransactionId,
    },
    Chargeback {
        client: ClientId,
        tx: TransactionId,
    },
}

/// The result of a transaction that could be processed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The transaction was applied, and these effects were written.
    Applied(Effects),
    /// The transaction was refused, and nothing was written.
    Rejected(Rejection),
}

/// A store operation failed. Unlike a [`Rejection`], this is a problem with
/// the backend, not with the transaction: the store may be unreachable, and
/// a transaction interrupted between its two writes may be half-written.
#[derive(Debug)]
pub struct StorageError(Box<dyn std::error::Error + Send + Sync>);

impl StorageError {
    fn new(err: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self(Box::new(err))
    }
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "storage error: {}", self.0)
    }
}

impl std::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref())
    }
}

/// The store answered differently on write than on read, so the view
/// `decide` saw was stale. Can only happen with a store shared with
/// another writer.
#[derive(Debug)]
struct StaleView {
    tx: TransactionId,
}

impl fmt::Display for StaleView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "tx {}: changed in the store during processing", self.tx)
    }
}

impl std::error::Error for StaleView {}

/// Runs [`decide`] against the given stores: loads what [`needs`] asks for,
/// decides, then writes the effects.
///
/// The two writes (transaction, then account) are separate store calls, so
/// they are only atomic if the stores can't fail, like the in-memory ones.
/// With a fallible backend, call [`decide`] directly and write the effects
/// in one database transaction instead.
pub struct Engine<C, T> {
    clients: C,
    transactions: T,
}

impl<C: ClientStore, T: TransactionStore> Engine<C, T> {
    pub fn new(clients: C, transactions: T) -> Self {
        Self {
            clients,
            transactions,
        }
    }

    pub fn clients(&self) -> &C {
        &self.clients
    }

    pub fn transactions(&self) -> &T {
        &self.transactions
    }

    /// Processes one transaction. A rejection is a normal `Ok` outcome;
    /// `Err` means the stores failed.
    pub fn process(&mut self, transaction: Transaction) -> Result<Outcome, StorageError> {
        let Needs { client, tx } = needs(&transaction);
        let view = View {
            client: self.clients.get(client).map_err(StorageError::new)?,
            transaction: self.transactions.get(tx).map_err(StorageError::new)?,
        };
        match decide(&transaction, &view) {
            Ok(effects) => {
                self.write(&effects)?;
                Ok(Outcome::Applied(effects))
            }
            Err(rejection) => Ok(Outcome::Rejected(rejection)),
        }
    }

    fn write(&mut self, effects: &Effects) -> Result<(), StorageError> {
        let tx = effects.tx;
        let written = match effects.change {
            TransactionChange::Insert(stored) => self.transactions.insert(tx, stored),
            TransactionChange::SetState(state) => self.transactions.set_state(tx, state),
        }
        .map_err(StorageError::new)?;
        if !written {
            return Err(StorageError::new(StaleView { tx }));
        }
        self.clients
            .save(effects.client, effects.account)
            .map_err(StorageError::new)
    }
}
