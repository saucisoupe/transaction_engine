//! Property-based tests: random sequences of transactions, with invariants
//! checked against the stores after every single step.
//!
//! IDs are drawn from a small range so transactions collide, get disputed,
//! resolved and charged back, and every rejection path is exercised.

mod common;

use std::collections::HashMap;

use common::*;
use proptest::prelude::*;
use rust_decimal::Decimal;
use txn_engine::store::{DisputeAction, StoredKind, StoredTransaction, TransactionState};
use txn_engine::{ClientId, Outcome, StorageError, Transaction, TransactionChange, TransactionId};

const CLIENTS: u16 = 3;
const TX_IDS: u32 = 12;

/// The client that "owns" a transaction ID in generated sequences.
fn owner(tx: u32) -> u16 {
    (tx % u32::from(CLIENTS)) as u16 + 1
}

/// Fully independent draws almost never line up a dispute with an existing
/// deposit of the right client, so the generator is steered: most rows name
/// the ID's owner, and deposits are the most frequent type. Wrong clients,
/// unknown IDs and invalid amounts still occur, so rejections stay covered.
fn transaction() -> impl Strategy<Value = Transaction> {
    let tx = 1..=TX_IDS;
    // 9 times out of 10 the row names the owner of the ID, else any client.
    let other_client = prop_oneof![
        9 => Just(None),
        1 => (1..=CLIENTS).prop_map(Some),
    ];
    // Mostly positive amounts with 4 decimals, plus zero and negatives.
    let amount = prop_oneof![
        8 => (1i64..=100_000).prop_map(|n| Decimal::new(n, 4)),
        1 => Just(Decimal::ZERO),
        1 => (-100_000i64..0).prop_map(|n| Decimal::new(n, 4)),
    ];
    // Chargebacks are the rarest: each one locks an account for the rest of
    // the sequence.
    let kind = prop_oneof![
        4 => Just(0u8),
        2 => Just(1u8),
        3 => Just(2u8),
        2 => Just(3u8),
        1 => Just(4u8),
    ];
    (kind, tx, other_client, amount).prop_map(|(kind, tx, other_client, amount)| {
        let client = ClientId::new(other_client.unwrap_or_else(|| owner(tx)));
        let tx = TransactionId::new(tx);
        match kind {
            0 => Transaction::Deposit { client, tx, amount },
            1 => Transaction::Withdrawal { client, tx, amount },
            2 => Transaction::Dispute { client, tx },
            3 => Transaction::Resolve { client, tx },
            _ => Transaction::Chargeback { client, tx },
        }
    })
}

fn dispute_action(transaction: &Transaction) -> Option<DisputeAction> {
    match transaction {
        Transaction::Dispute { .. } => Some(DisputeAction::Dispute),
        Transaction::Resolve { .. } => Some(DisputeAction::Resolve),
        Transaction::Chargeback { .. } => Some(DisputeAction::Chargeback),
        _ => None,
    }
}

/// Invariants that must hold on the stores at any point in time.
fn check_store_invariants(engine: &TestEngine) -> Result<(), TestCaseError> {
    let clients = &engine.clients().clients;
    let transactions = &engine.transactions().transactions;

    // Every stored transaction belongs to an existing account, and every
    // account has at least one stored transaction (accounts are only saved
    // by a successful transaction).
    for stored in transactions.values() {
        prop_assert!(clients.contains_key(&stored.client), "orphan tx {stored:?}");
    }

    for (id, account) in clients {
        let own: Vec<&StoredTransaction> =
            transactions.values().filter(|t| t.client == *id).collect();
        prop_assert!(!own.is_empty(), "client {id} has no transactions");

        let sum = |pred: &dyn Fn(&StoredTransaction) -> bool| -> Decimal {
            own.iter().filter(|t| pred(t)).map(|t| t.amount).sum()
        };
        let deposit = |t: &StoredTransaction| t.kind == StoredKind::Deposit;

        // held is exactly the sum of the client's disputed deposits.
        let disputed = sum(&|t| deposit(t) && t.state == TransactionState::Disputed);
        prop_assert_eq!(account.held, disputed, "client {} held", id);
        prop_assert!(account.held >= Decimal::ZERO, "client {id} held < 0");

        // Money is conserved: total = deposits not charged back - withdrawals.
        let credited = sum(&|t| deposit(t) && t.state != TransactionState::ChargedBack);
        let withdrawn = sum(&|t| t.kind == StoredKind::Withdrawal);
        prop_assert_eq!(
            account.total(),
            Some(credited - withdrawn),
            "client {} total",
            id
        );

        // An account is locked iff one of its deposits was charged back.
        let charged_back = own.iter().any(|t| t.state == TransactionState::ChargedBack);
        prop_assert_eq!(account.locked, charged_back, "client {} locked", id);

        // Only deposits ever leave Processed; amounts are always positive.
        for t in &own {
            prop_assert!(t.amount > Decimal::ZERO, "non-positive stored amount {t:?}");
            if t.kind == StoredKind::Withdrawal {
                prop_assert_eq!(t.state, TransactionState::Processed);
            }
        }
    }
    Ok(())
}

/// Invariants on a single step, comparing the stores before and after.
fn check_step(
    transaction: &Transaction,
    result: &Result<Outcome, StorageError>,
    before: &(TestClientStore, TestTransactionStore),
    engine: &TestEngine,
) -> Result<(), TestCaseError> {
    let (clients_before, txs_before) = before;
    let txs_before: &HashMap<_, _> = &txs_before.transactions;
    let txs_after = &engine.transactions().transactions;

    let effects = match result {
        Err(err) => {
            return Err(TestCaseError::fail(format!(
                "unexpected storage error: {err}"
            )));
        }
        // A rejected transaction changes nothing.
        Ok(Outcome::Rejected(reason)) => {
            prop_assert_eq!(
                &engine.clients().clients,
                &clients_before.clients,
                "{}",
                reason
            );
            prop_assert_eq!(txs_after, txs_before, "{}", reason);
            return Ok(());
        }
        Ok(Outcome::Applied(effects)) => effects,
    };

    // The returned effects are exactly what was written: the account is
    // saved as given, no other account changed, and the transaction
    // change matches.
    let clients_after = &engine.clients().clients;
    prop_assert_eq!(clients_after.get(&effects.client), Some(&effects.account));
    for (id, account) in clients_after {
        if *id != effects.client {
            prop_assert_eq!(
                clients_before.clients.get(id),
                Some(account),
                "client {} changed",
                id
            );
        }
    }
    let expected = match effects.change {
        TransactionChange::Insert(stored) => Some(stored),
        TransactionChange::SetState(state) => txs_before
            .get(&effects.tx)
            .map(|old| StoredTransaction { state, ..*old }),
    };
    prop_assert_eq!(
        txs_after.get(&effects.tx).copied(),
        expected,
        "tx {}",
        effects.tx
    );

    // Stored transactions are never removed, and their kind, client and
    // amount never change.
    for (id, old) in txs_before {
        let new = txs_after.get(id);
        prop_assert!(new.is_some(), "tx {id} disappeared");
        let new = new.unwrap();
        prop_assert_eq!(
            (old.kind, old.client, old.amount),
            (new.kind, new.client, new.amount),
            "tx {} immutable fields changed",
            id
        );
    }

    let changed: Vec<_> = txs_after
        .iter()
        .filter(|(id, new)| txs_before.get(id) != Some(new))
        .collect();
    prop_assert_eq!(
        changed.len(),
        1,
        "a successful step must touch exactly one tx"
    );
    let (id, new) = changed[0];

    match dispute_action(transaction) {
        // Deposit/withdrawal: one new transaction, inserted as Processed.
        None => {
            prop_assert!(!txs_before.contains_key(id), "tx {id} overwritten");
            prop_assert_eq!(new.state, TransactionState::Processed);
        }
        // Dispute/resolve/chargeback: exactly the transition `next` allows.
        Some(action) => {
            let old = txs_before.get(id);
            prop_assert!(old.is_some(), "dispute action created tx {id}");
            let old = old.unwrap();
            prop_assert_eq!(
                Some(new.state),
                old.state.next(action),
                "tx {} --{}-->",
                id,
                action
            );
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn invariants_hold_after_every_step(transactions in prop::collection::vec(transaction(), 1..60)) {
        let mut engine = engine();
        for transaction in transactions {
            let before = (engine.clients().clone(), engine.transactions().clone());
            let result = engine.process(transaction.clone());
            check_step(&transaction, &result, &before, &engine)?;
            check_store_invariants(&engine)?;
        }
    }
}
