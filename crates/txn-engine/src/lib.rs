//! Transaction engine: domain types and transaction processing.
//!
//! Knows nothing about CSV or any other I/O format: transactions come in as
//! `Transaction` values, and accounts are read back through `ClientStore`.

pub mod store;

use std::fmt;

use rust_decimal::Decimal;

use store::{
    Client, ClientStore, DisputeAction, StoredKind, StoredTransaction, TransactionState,
    TransactionStore,
};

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
        amount: Decimal,
    },
    Withdrawal {
        client: ClientId,
        tx: TransactionId,
        amount: Decimal,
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

/// Why a transaction could not be applied. A rejected transaction leaves
/// both stores unchanged, except possibly for `Storage` (see its doc).
#[derive(Debug)]
pub enum EngineError {
    /// The account is locked: no transaction is allowed on it.
    AccountLocked {
        client: ClientId,
    },
    /// A deposit or withdrawal reuses an existing transaction ID.
    DuplicateTransaction {
        tx: TransactionId,
    },
    /// A deposit or withdrawal amount must be strictly positive.
    InvalidAmount {
        tx: TransactionId,
        amount: Decimal,
    },
    InsufficientFunds {
        client: ClientId,
        tx: TransactionId,
    },
    /// A dispute/resolve/chargeback refers to a transaction we don't know.
    UnknownTransaction {
        tx: TransactionId,
    },
    /// A dispute/resolve/chargeback names a client that doesn't own the transaction.
    ClientMismatch {
        client: ClientId,
        tx: TransactionId,
    },
    /// Only deposits can be disputed.
    NotDisputable {
        tx: TransactionId,
    },
    /// The state machine doesn't allow `action` from the transaction's current state.
    InvalidTransition {
        tx: TransactionId,
        state: TransactionState,
        action: DisputeAction,
    },
    /// The new balance (available, held or their total) would exceed what
    /// `Decimal` can represent.
    Overflow {
        tx: TransactionId,
    },
    /// A store operation failed. Unlike the other variants this is not a
    /// problem with the transaction: the store may be unreachable, and a
    /// transaction interrupted half-way may have been partly written.
    Storage(Box<dyn std::error::Error + Send + Sync>),
}

impl EngineError {
    fn storage(err: impl std::error::Error + Send + Sync + 'static) -> Self {
        EngineError::Storage(Box::new(err))
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::AccountLocked { client } => {
                write!(f, "client {client}: account is locked")
            }
            EngineError::DuplicateTransaction { tx } => {
                write!(f, "tx {tx}: duplicate transaction ID")
            }
            EngineError::InvalidAmount { tx, amount } => {
                write!(f, "tx {tx}: amount must be positive, got {amount}")
            }
            EngineError::InsufficientFunds { client, tx } => {
                write!(f, "tx {tx}: insufficient funds for client {client}")
            }
            EngineError::UnknownTransaction { tx } => write!(f, "tx {tx}: unknown transaction"),
            EngineError::ClientMismatch { client, tx } => {
                write!(f, "tx {tx}: does not belong to client {client}")
            }
            EngineError::NotDisputable { tx } => {
                write!(f, "tx {tx}: only deposits can be disputed")
            }
            EngineError::InvalidTransition { tx, state, action } => {
                write!(
                    f,
                    "tx {tx}: cannot {action} a transaction in state {state:?}"
                )
            }
            EngineError::Overflow { tx } => write!(f, "tx {tx}: balance would overflow"),
            EngineError::Storage(err) => write!(f, "storage error: {err}"),
        }
    }
}

impl std::error::Error for EngineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            EngineError::Storage(err) => Some(err.as_ref()),
            _ => None,
        }
    }
}

/// Applies transactions to client accounts, using the given stores.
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

    /// Applies one transaction. On error nothing is changed.
    pub fn process(&mut self, transaction: Transaction) -> Result<(), EngineError> {
        match transaction {
            Transaction::Deposit { client, tx, amount } => self.deposit(client, tx, amount),
            Transaction::Withdrawal { client, tx, amount } => self.withdrawal(client, tx, amount),
            Transaction::Dispute { client, tx } => {
                self.dispute_action(client, tx, DisputeAction::Dispute)
            }
            Transaction::Resolve { client, tx } => {
                self.dispute_action(client, tx, DisputeAction::Resolve)
            }
            Transaction::Chargeback { client, tx } => {
                self.dispute_action(client, tx, DisputeAction::Chargeback)
            }
        }
    }

    fn deposit(
        &mut self,
        client_id: ClientId,
        tx: TransactionId,
        amount: Decimal,
    ) -> Result<(), EngineError> {
        let mut client = self.unlocked_client(client_id)?;
        ensure_positive(tx, amount)?;
        client.available = checked_add(tx, client.available, amount)?;
        ensure_total_fits(tx, &client)?;
        self.store_transaction(tx, StoredKind::Deposit, client_id, amount)?;
        self.save_client(client_id, client)
    }

    fn withdrawal(
        &mut self,
        client_id: ClientId,
        tx: TransactionId,
        amount: Decimal,
    ) -> Result<(), EngineError> {
        let mut client = self.unlocked_client(client_id)?;
        ensure_positive(tx, amount)?;
        if client.available < amount {
            return Err(EngineError::InsufficientFunds {
                client: client_id,
                tx,
            });
        }
        client.available = checked_sub(tx, client.available, amount)?;
        ensure_total_fits(tx, &client)?;
        self.store_transaction(tx, StoredKind::Withdrawal, client_id, amount)?;
        self.save_client(client_id, client)
    }

    /// Applies a dispute, resolve or chargeback. The allowed transitions are
    /// defined in one place, `TransactionState::next`; this method only checks
    /// the referenced transaction and moves the money.
    fn dispute_action(
        &mut self,
        client_id: ClientId,
        tx: TransactionId,
        action: DisputeAction,
    ) -> Result<(), EngineError> {
        let mut client = self.unlocked_client(client_id)?;
        let stored = self.disputable_deposit(client_id, tx)?;
        let next = stored
            .state
            .next(action)
            .ok_or(EngineError::InvalidTransition {
                tx,
                state: stored.state,
                action,
            })?;

        let amount = stored.amount;
        match action {
            DisputeAction::Dispute => {
                client.available = checked_sub(tx, client.available, amount)?;
                client.held = checked_add(tx, client.held, amount)?;
            }
            DisputeAction::Resolve => {
                client.held = checked_sub(tx, client.held, amount)?;
                client.available = checked_add(tx, client.available, amount)?;
            }
            DisputeAction::Chargeback => {
                client.held = checked_sub(tx, client.held, amount)?;
                client.locked = true;
            }
        }
        ensure_total_fits(tx, &client)?;

        if !self
            .transactions
            .set_state(tx, next)
            .map_err(EngineError::storage)?
        {
            return Err(EngineError::UnknownTransaction { tx });
        }
        self.save_client(client_id, client)
    }

    /// Loads a client (an empty account if new). A locked account rejects everything.
    fn unlocked_client(&self, id: ClientId) -> Result<Client, EngineError> {
        let client = self
            .clients
            .get(id)
            .map_err(EngineError::storage)?
            .unwrap_or_default();
        if client.locked {
            return Err(EngineError::AccountLocked { client: id });
        }
        Ok(client)
    }

    fn save_client(&mut self, id: ClientId, client: Client) -> Result<(), EngineError> {
        self.clients.save(id, client).map_err(EngineError::storage)
    }

    fn store_transaction(
        &mut self,
        tx: TransactionId,
        kind: StoredKind,
        client: ClientId,
        amount: Decimal,
    ) -> Result<(), EngineError> {
        let stored = StoredTransaction {
            kind,
            client,
            amount,
            state: TransactionState::Processed,
        };
        if self
            .transactions
            .insert(tx, stored)
            .map_err(EngineError::storage)?
        {
            Ok(())
        } else {
            Err(EngineError::DuplicateTransaction { tx })
        }
    }

    /// Finds the deposit a dispute/resolve/chargeback refers to and checks it
    /// belongs to `client_id`. The state is checked by the caller.
    fn disputable_deposit(
        &self,
        client_id: ClientId,
        tx: TransactionId,
    ) -> Result<StoredTransaction, EngineError> {
        let stored = self
            .transactions
            .get(tx)
            .map_err(EngineError::storage)?
            .ok_or(EngineError::UnknownTransaction { tx })?;
        if stored.client != client_id {
            return Err(EngineError::ClientMismatch {
                client: client_id,
                tx,
            });
        }
        if stored.kind != StoredKind::Deposit {
            return Err(EngineError::NotDisputable { tx });
        }
        Ok(stored)
    }
}

/// Deposit and withdrawal amounts must be strictly positive.
fn ensure_positive(tx: TransactionId, amount: Decimal) -> Result<(), EngineError> {
    if amount <= Decimal::ZERO {
        return Err(EngineError::InvalidAmount { tx, amount });
    }
    Ok(())
}

// All balance arithmetic goes through these: `Decimal`'s operators panic on
// overflow, which would crash the whole run on a single bad row.

fn checked_add(tx: TransactionId, a: Decimal, b: Decimal) -> Result<Decimal, EngineError> {
    a.checked_add(b).ok_or(EngineError::Overflow { tx })
}

fn checked_sub(tx: TransactionId, a: Decimal, b: Decimal) -> Result<Decimal, EngineError> {
    a.checked_sub(b).ok_or(EngineError::Overflow { tx })
}

/// `available` and `held` can each fit while their sum doesn't; refuse to
/// save such an account so `Client::total()` is always `Some`.
fn ensure_total_fits(tx: TransactionId, client: &Client) -> Result<(), EngineError> {
    client
        .total()
        .map(|_| ())
        .ok_or(EngineError::Overflow { tx })
}
