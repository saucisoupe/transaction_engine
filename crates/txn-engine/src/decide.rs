//! The processing rules, as a pure function.
//!
//! Processing a transaction is split in three steps, so the caller controls
//! all I/O:
//!
//! 1. [`needs`] says which account and which stored transaction to load.
//! 2. [`decide`] checks the rules against what was loaded (a [`View`]) and
//!    returns the [`Effects`] to write, or a [`Rejection`]. It does no I/O.
//! 3. The caller writes the effects, ideally atomically (e.g. in one
//!    database transaction, with the rows from step 1 locked).
//!
//! [`crate::Engine`] is a ready-made caller for the store traits.

use std::fmt;

use rust_decimal::Decimal;

use crate::store::{Client, DisputeAction, StoredKind, StoredTransaction, TransactionState};
use crate::{ClientId, Transaction, TransactionId};

/// What [`decide`] needs to see: one account and one stored transaction.
///
/// For a deposit or withdrawal, `tx` is loaded to detect a duplicate ID. For
/// a dispute, resolve or chargeback, it's the deposit being referred to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Needs {
    pub client: ClientId,
    pub tx: TransactionId,
}

pub fn needs(transaction: &Transaction) -> Needs {
    let (client, tx) = match *transaction {
        Transaction::Deposit { client, tx, .. }
        | Transaction::Withdrawal { client, tx, .. }
        | Transaction::Dispute { client, tx }
        | Transaction::Resolve { client, tx }
        | Transaction::Chargeback { client, tx } => (client, tx),
    };
    Needs { client, tx }
}

/// The current state of what [`needs`] asked for. `None` means not found:
/// a new client, or an unknown transaction ID.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct View {
    pub client: Option<Client>,
    pub transaction: Option<StoredTransaction>,
}

/// The change to one stored transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionChange {
    /// A deposit or withdrawal: store it. Its ID was free in the view.
    Insert(StoredTransaction),
    /// A dispute, resolve or chargeback: move the referenced deposit to a
    /// new state. It existed in the view.
    SetState(TransactionState),
}

/// Everything a successful transaction writes: the new account, and one
/// change to one stored transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Effects {
    pub client: ClientId,
    /// The account after the transaction, to save in full.
    pub account: Client,
    pub tx: TransactionId,
    pub change: TransactionChange,
}

/// Why a transaction was refused. This is a normal outcome, not a failure:
/// nothing is to be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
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
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Rejection::AccountLocked { client } => {
                write!(f, "client {client}: account is locked")
            }
            Rejection::DuplicateTransaction { tx } => {
                write!(f, "tx {tx}: duplicate transaction ID")
            }
            Rejection::InvalidAmount { tx, amount } => {
                write!(f, "tx {tx}: amount must be positive, got {amount}")
            }
            Rejection::InsufficientFunds { client, tx } => {
                write!(f, "tx {tx}: insufficient funds for client {client}")
            }
            Rejection::UnknownTransaction { tx } => write!(f, "tx {tx}: unknown transaction"),
            Rejection::ClientMismatch { client, tx } => {
                write!(f, "tx {tx}: does not belong to client {client}")
            }
            Rejection::NotDisputable { tx } => {
                write!(f, "tx {tx}: only deposits can be disputed")
            }
            Rejection::InvalidTransition { tx, state, action } => {
                write!(
                    f,
                    "tx {tx}: cannot {action} a transaction in state {state:?}"
                )
            }
            Rejection::Overflow { tx } => write!(f, "tx {tx}: balance would overflow"),
        }
    }
}

impl std::error::Error for Rejection {}

/// Applies the rules to `transaction`, given the current state in `view`.
///
/// Pure: no I/O, and the same input always gives the same result. `view`
/// must hold what [`needs`] asked for, as it is at write time.
pub fn decide(transaction: &Transaction, view: &View) -> Result<Effects, Rejection> {
    let Needs { client, tx } = needs(transaction);
    let account = view.client.unwrap_or_default();
    if account.locked {
        return Err(Rejection::AccountLocked { client });
    }

    let (account, change) = match *transaction {
        Transaction::Deposit { amount, .. } => {
            ensure_positive(tx, amount)?;
            let mut account = account;
            account.available = checked_add(tx, account.available, amount)?;
            ensure_total_fits(tx, &account)?;
            ensure_new(tx, view)?;
            (account, insert(StoredKind::Deposit, client, amount))
        }
        Transaction::Withdrawal { amount, .. } => {
            ensure_positive(tx, amount)?;
            if account.available < amount {
                return Err(Rejection::InsufficientFunds { client, tx });
            }
            let mut account = account;
            account.available = checked_sub(tx, account.available, amount)?;
            ensure_total_fits(tx, &account)?;
            ensure_new(tx, view)?;
            (account, insert(StoredKind::Withdrawal, client, amount))
        }
        Transaction::Dispute { .. } => {
            dispute_action(client, tx, account, view, DisputeAction::Dispute)?
        }
        Transaction::Resolve { .. } => {
            dispute_action(client, tx, account, view, DisputeAction::Resolve)?
        }
        Transaction::Chargeback { .. } => {
            dispute_action(client, tx, account, view, DisputeAction::Chargeback)?
        }
    };

    Ok(Effects {
        client,
        account,
        tx,
        change,
    })
}

/// A dispute, resolve or chargeback. The allowed transitions are defined in
/// one place, `TransactionState::next`; this only checks the referenced
/// transaction and moves the money.
fn dispute_action(
    client: ClientId,
    tx: TransactionId,
    mut account: Client,
    view: &View,
    action: DisputeAction,
) -> Result<(Client, TransactionChange), Rejection> {
    let stored = view
        .transaction
        .ok_or(Rejection::UnknownTransaction { tx })?;
    if stored.client != client {
        return Err(Rejection::ClientMismatch { client, tx });
    }
    if stored.kind != StoredKind::Deposit {
        return Err(Rejection::NotDisputable { tx });
    }
    let next = stored
        .state
        .next(action)
        .ok_or(Rejection::InvalidTransition {
            tx,
            state: stored.state,
            action,
        })?;

    let amount = stored.amount;
    match action {
        DisputeAction::Dispute => {
            account.available = checked_sub(tx, account.available, amount)?;
            account.held = checked_add(tx, account.held, amount)?;
        }
        DisputeAction::Resolve => {
            account.held = checked_sub(tx, account.held, amount)?;
            account.available = checked_add(tx, account.available, amount)?;
        }
        DisputeAction::Chargeback => {
            account.held = checked_sub(tx, account.held, amount)?;
            account.locked = true;
        }
    }
    ensure_total_fits(tx, &account)?;
    Ok((account, TransactionChange::SetState(next)))
}

fn insert(kind: StoredKind, client: ClientId, amount: Decimal) -> TransactionChange {
    TransactionChange::Insert(StoredTransaction {
        kind,
        client,
        amount,
        state: TransactionState::Processed,
    })
}

/// Deposit and withdrawal amounts must be strictly positive.
fn ensure_positive(tx: TransactionId, amount: Decimal) -> Result<(), Rejection> {
    if amount <= Decimal::ZERO {
        return Err(Rejection::InvalidAmount { tx, amount });
    }
    Ok(())
}

/// A deposit or withdrawal must use a transaction ID that isn't stored yet.
fn ensure_new(tx: TransactionId, view: &View) -> Result<(), Rejection> {
    match view.transaction {
        Some(_) => Err(Rejection::DuplicateTransaction { tx }),
        None => Ok(()),
    }
}

// All balance arithmetic goes through these: `Decimal`'s operators panic on
// overflow, which would crash the whole run on a single bad row.

fn checked_add(tx: TransactionId, a: Decimal, b: Decimal) -> Result<Decimal, Rejection> {
    a.checked_add(b).ok_or(Rejection::Overflow { tx })
}

fn checked_sub(tx: TransactionId, a: Decimal, b: Decimal) -> Result<Decimal, Rejection> {
    a.checked_sub(b).ok_or(Rejection::Overflow { tx })
}

/// `available` and `held` can each fit while their sum doesn't; refuse such
/// an account so `Client::total()` is always `Some`.
fn ensure_total_fits(tx: TransactionId, account: &Client) -> Result<(), Rejection> {
    account
        .total()
        .map(|_| ())
        .ok_or(Rejection::Overflow { tx })
}
