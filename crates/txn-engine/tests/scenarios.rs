//! One test per engine rule: the happy path of each transaction type, and
//! every way a transaction can be rejected.

mod common;

use common::*;
use txn_engine::EngineError;
use txn_engine::store::TransactionState;

// ---------- deposits and withdrawals ----------

#[test]
fn deposit_credits_available() {
    let mut engine = engine();
    engine.process(deposit(1, 1, "1.5")).unwrap();
    engine.process(deposit(1, 2, "2.25")).unwrap();
    assert_account(&engine, 1, "3.75", "0", false);
    assert_eq!(state_of(&engine, 1), Some(TransactionState::Processed));
}

#[test]
fn withdrawal_debits_available() {
    let mut engine = engine();
    engine.process(deposit(1, 1, "5.0")).unwrap();
    engine.process(withdrawal(1, 2, "1.5")).unwrap();
    assert_account(&engine, 1, "3.5", "0", false);
}

#[test]
fn withdrawal_of_the_whole_balance_is_allowed() {
    let mut engine = engine();
    engine.process(deposit(1, 1, "2.0")).unwrap();
    engine.process(withdrawal(1, 2, "2.0")).unwrap();
    assert_account(&engine, 1, "0", "0", false);
}

#[test]
fn withdrawal_with_insufficient_funds_is_rejected() {
    let mut engine = engine();
    engine.process(deposit(1, 1, "1.0")).unwrap();
    let err = engine.process(withdrawal(1, 2, "1.0001")).unwrap_err();
    assert!(
        matches!(err, EngineError::InsufficientFunds { .. }),
        "{err}"
    );
    assert_account(&engine, 1, "1.0", "0", false);
    assert_eq!(
        state_of(&engine, 2),
        None,
        "rejected withdrawal must not be stored"
    );
}

#[test]
fn withdrawal_from_unknown_client_is_rejected_without_creating_it() {
    let mut engine = engine();
    let err = engine.process(withdrawal(7, 1, "1.0")).unwrap_err();
    assert!(
        matches!(err, EngineError::InsufficientFunds { .. }),
        "{err}"
    );
    assert!(engine.clients().clients.is_empty());
}

#[test]
fn non_positive_amounts_are_rejected() {
    for amount in ["0", "0.0000", "-1.0"] {
        let mut engine = engine();
        let err = engine.process(deposit(1, 1, amount)).unwrap_err();
        assert!(
            matches!(err, EngineError::InvalidAmount { .. }),
            "deposit {amount}: {err}"
        );
        let err = engine.process(withdrawal(1, 2, amount)).unwrap_err();
        assert!(
            matches!(err, EngineError::InvalidAmount { .. }),
            "withdrawal {amount}: {err}"
        );
        assert!(engine.clients().clients.is_empty());
        assert!(engine.transactions().transactions.is_empty());
    }
}

#[test]
fn duplicate_transaction_id_is_rejected() {
    let mut engine = engine();
    engine.process(deposit(1, 1, "1.0")).unwrap();
    let err = engine.process(deposit(1, 1, "5.0")).unwrap_err();
    assert!(
        matches!(err, EngineError::DuplicateTransaction { .. }),
        "{err}"
    );
    // Across types and clients too. Client 2 needs funds, since the balance
    // is checked before the ID.
    engine.process(deposit(2, 2, "1.0")).unwrap();
    let err = engine.process(withdrawal(2, 1, "0.5")).unwrap_err();
    assert!(
        matches!(err, EngineError::DuplicateTransaction { .. }),
        "{err}"
    );
    assert_account(&engine, 1, "1.0", "0", false);
}

#[test]
fn id_of_a_rejected_transaction_can_be_reused() {
    let mut engine = engine();
    engine.process(deposit(1, 1, "-1.0")).unwrap_err();
    engine.process(deposit(1, 1, "1.0")).unwrap();
    assert_account(&engine, 1, "1.0", "0", false);
}

// ---------- overflow ----------

/// `Decimal::MAX`: the largest balance `Decimal` can represent.
const MAX: &str = "79228162514264337593543950335";

#[test]
fn deposit_overflowing_available_is_rejected() {
    let mut engine = engine();
    engine.process(deposit(1, 1, MAX)).unwrap();
    let before = (engine.clients().clone(), engine.transactions().clone());

    let err = engine.process(deposit(1, 2, "1")).unwrap_err();
    assert!(matches!(err, EngineError::Overflow { .. }), "{err}");

    let after = (engine.clients().clone(), engine.transactions().clone());
    assert_eq!(before, after, "overflowing deposit changed the stores");
    assert_eq!(state_of(&engine, 2), None);
}

#[test]
fn deposit_overflowing_total_is_rejected() {
    // available and held each fit, but available + held doesn't.
    let half = "39614081257132168796771975168"; // MAX / 2, rounded up
    let mut engine = engine();
    engine.process(deposit(1, 1, half)).unwrap();
    engine.process(dispute(1, 1)).unwrap();
    let before = (engine.clients().clone(), engine.transactions().clone());

    let err = engine.process(deposit(1, 2, half)).unwrap_err();
    assert!(matches!(err, EngineError::Overflow { .. }), "{err}");

    let after = (engine.clients().clone(), engine.transactions().clone());
    assert_eq!(before, after, "overflowing deposit changed the stores");
    assert_account(&engine, 1, "0", half, false);
}

// ---------- dispute lifecycle ----------

#[test]
fn dispute_moves_funds_from_available_to_held() {
    let mut engine = engine();
    engine.process(deposit(1, 1, "3.0")).unwrap();
    engine.process(deposit(1, 2, "1.0")).unwrap();
    engine.process(dispute(1, 1)).unwrap();
    assert_account(&engine, 1, "1.0", "3.0", false);
    assert_eq!(state_of(&engine, 1), Some(TransactionState::Disputed));
}

#[test]
fn resolve_releases_held_funds() {
    let mut engine = engine();
    engine.process(deposit(1, 1, "3.0")).unwrap();
    engine.process(dispute(1, 1)).unwrap();
    engine.process(resolve(1, 1)).unwrap();
    assert_account(&engine, 1, "3.0", "0", false);
    assert_eq!(state_of(&engine, 1), Some(TransactionState::Resolved));
}

#[test]
fn chargeback_removes_held_funds_and_locks_the_account() {
    let mut engine = engine();
    engine.process(deposit(1, 1, "3.0")).unwrap();
    engine.process(deposit(1, 2, "1.0")).unwrap();
    engine.process(dispute(1, 1)).unwrap();
    engine.process(chargeback(1, 1)).unwrap();
    assert_account(&engine, 1, "1.0", "0", true);
    assert_eq!(state_of(&engine, 1), Some(TransactionState::ChargedBack));
}

#[test]
fn dispute_after_withdrawal_can_make_available_negative() {
    // Current behavior (open question in IMPLEMENTATION.md): allowed.
    let mut engine = engine();
    engine.process(deposit(1, 1, "10.0")).unwrap();
    engine.process(withdrawal(1, 2, "10.0")).unwrap();
    engine.process(dispute(1, 1)).unwrap();
    assert_account(&engine, 1, "-10.0", "10.0", false);
}

// ---------- invalid transitions ----------

#[test]
fn invalid_transitions_are_rejected() {
    use TransactionState::*;

    // (setup after the deposit, action under test, state the tx is in)
    type Step = fn(u16, u32) -> txn_engine::Transaction;
    // ChargedBack isn't listed: the account is locked by then, so the lock
    // check fires first (see `locked_account_rejects_every_transaction_type`).
    let cases: [(&[Step], Step, TransactionState); 6] = [
        (&[], resolve, Processed),
        (&[], chargeback, Processed),
        (&[dispute], dispute, Disputed),
        (&[dispute, resolve], dispute, Resolved),
        (&[dispute, resolve], resolve, Resolved),
        (&[dispute, resolve], chargeback, Resolved),
    ];

    for (setup, action, state) in cases {
        let mut engine = engine();
        engine.process(deposit(1, 1, "2.0")).unwrap();
        for step in setup {
            engine.process(step(1, 1)).unwrap();
        }
        let before = (engine.clients().clone(), engine.transactions().clone());
        let err = engine.process(action(1, 1)).unwrap_err();
        assert!(
            matches!(err, EngineError::InvalidTransition { state: s, .. } if s == state),
            "{err}"
        );
        let after = (engine.clients().clone(), engine.transactions().clone());
        assert_eq!(
            before, after,
            "rejected transition changed the stores: {err}"
        );
    }
}

#[test]
fn dispute_on_unknown_transaction_is_rejected() {
    let mut engine = engine();
    engine.process(deposit(1, 1, "1.0")).unwrap();
    for action in [dispute(1, 99), resolve(1, 99), chargeback(1, 99)] {
        let err = engine.process(action).unwrap_err();
        assert!(
            matches!(err, EngineError::UnknownTransaction { .. }),
            "{err}"
        );
    }
}

#[test]
fn dispute_by_another_client_is_rejected() {
    let mut engine = engine();
    engine.process(deposit(1, 1, "1.0")).unwrap();
    let err = engine.process(dispute(2, 1)).unwrap_err();
    assert!(matches!(err, EngineError::ClientMismatch { .. }), "{err}");
    assert_account(&engine, 1, "1.0", "0", false);
}

#[test]
fn dispute_on_withdrawal_is_rejected() {
    let mut engine = engine();
    engine.process(deposit(1, 1, "5.0")).unwrap();
    engine.process(withdrawal(1, 2, "1.0")).unwrap();
    let err = engine.process(dispute(1, 2)).unwrap_err();
    assert!(matches!(err, EngineError::NotDisputable { .. }), "{err}");
}

// ---------- locked accounts ----------

#[test]
fn locked_account_rejects_every_transaction_type() {
    let mut engine = engine();
    engine.process(deposit(1, 1, "5.0")).unwrap();
    engine.process(deposit(1, 2, "1.0")).unwrap();
    engine.process(dispute(1, 1)).unwrap();
    engine.process(chargeback(1, 1)).unwrap();

    for transaction in [
        deposit(1, 10, "1.0"),
        withdrawal(1, 11, "0.5"),
        dispute(1, 2),
        resolve(1, 2),
        chargeback(1, 2),
    ] {
        let err = engine.process(transaction).unwrap_err();
        assert!(matches!(err, EngineError::AccountLocked { .. }), "{err}");
    }
    assert_account(&engine, 1, "1.0", "0", true);
}

#[test]
fn locking_one_account_does_not_affect_others() {
    let mut engine = engine();
    engine.process(deposit(1, 1, "5.0")).unwrap();
    engine.process(deposit(2, 2, "5.0")).unwrap();
    engine.process(dispute(1, 1)).unwrap();
    engine.process(chargeback(1, 1)).unwrap();
    engine.process(withdrawal(2, 3, "1.0")).unwrap();
    assert_account(&engine, 2, "4.0", "0", false);
}

// ---------- storage failures ----------

#[test]
fn client_store_failure_is_reported_as_storage_error() {
    let mut engine = txn_engine::Engine::new(
        common::TestClientStore {
            fail: true,
            ..Default::default()
        },
        common::TestTransactionStore::default(),
    );
    let err = engine.process(deposit(1, 2, "1.0")).unwrap_err();
    assert!(matches!(err, EngineError::Storage(_)), "{err}");
    assert!(std::error::Error::source(&err).is_some());
}

#[test]
fn transaction_store_failure_is_reported_as_storage_error() {
    let mut engine = txn_engine::Engine::new(
        common::TestClientStore::default(),
        common::TestTransactionStore {
            fail: true,
            ..Default::default()
        },
    );
    let err = engine.process(deposit(1, 1, "1.0")).unwrap_err();
    assert!(matches!(err, EngineError::Storage(_)), "{err}");
}
