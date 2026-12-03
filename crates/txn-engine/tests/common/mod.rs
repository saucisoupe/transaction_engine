//! Test support shared by the engine's integration tests.
//!
//! The engine crate can't use `txn-memstore` here (it depends on the
//! engine), so these are small test stores. Their contents are public so
//! tests can inspect and snapshot them, and they can be told to fail to
//! exercise `StorageError`.

#![allow(dead_code)]

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use rust_decimal::Decimal;
use txn_engine::store::{
    Client, ClientStore, StoredTransaction, TransactionState, TransactionStore,
};
use txn_engine::{
    Amount, ClientId, Effects, Engine, Outcome, Rejection, Transaction, TransactionId,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestStoreError;

impl fmt::Display for TestStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("test store failure")
    }
}

impl std::error::Error for TestStoreError {}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TestClientStore {
    pub clients: HashMap<ClientId, Client>,
    /// When true, every operation fails.
    pub fail: bool,
}

impl ClientStore for TestClientStore {
    type Error = TestStoreError;

    fn get(&self, id: ClientId) -> Result<Option<Client>, Self::Error> {
        if self.fail {
            return Err(TestStoreError);
        }
        Ok(self.clients.get(&id).copied())
    }

    fn save(&mut self, id: ClientId, client: Client) -> Result<(), Self::Error> {
        if self.fail {
            return Err(TestStoreError);
        }
        self.clients.insert(id, client);
        Ok(())
    }

    fn iter(&self) -> impl Iterator<Item = Result<(ClientId, Client), Self::Error>> {
        self.clients.iter().map(|(id, client)| Ok((*id, *client)))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TestTransactionStore {
    pub transactions: HashMap<TransactionId, StoredTransaction>,
    /// When true, every operation fails.
    pub fail: bool,
}

impl TransactionStore for TestTransactionStore {
    type Error = TestStoreError;

    fn get(&self, id: TransactionId) -> Result<Option<StoredTransaction>, Self::Error> {
        if self.fail {
            return Err(TestStoreError);
        }
        Ok(self.transactions.get(&id).copied())
    }

    fn insert(&mut self, id: TransactionId, tx: StoredTransaction) -> Result<bool, Self::Error> {
        if self.fail {
            return Err(TestStoreError);
        }
        if self.transactions.contains_key(&id) {
            return Ok(false);
        }
        self.transactions.insert(id, tx);
        Ok(true)
    }

    fn set_state(
        &mut self,
        id: TransactionId,
        state: TransactionState,
    ) -> Result<bool, Self::Error> {
        if self.fail {
            return Err(TestStoreError);
        }
        Ok(match self.transactions.get_mut(&id) {
            Some(tx) => {
                tx.state = state;
                true
            }
            None => false,
        })
    }
}

pub type TestEngine = Engine<TestClientStore, TestTransactionStore>;

pub fn engine() -> TestEngine {
    Engine::new(TestClientStore::default(), TestTransactionStore::default())
}

/// Processes `transaction`, which must be applied.
#[track_caller]
pub fn apply(engine: &mut TestEngine, transaction: Transaction) -> Effects {
    match engine.process(transaction) {
        Ok(Outcome::Applied(effects)) => effects,
        other => panic!("expected Applied, got {other:?}"),
    }
}

/// Processes `transaction`, which must be rejected.
#[track_caller]
pub fn reject(engine: &mut TestEngine, transaction: Transaction) -> Rejection {
    match engine.process(transaction) {
        Ok(Outcome::Rejected(rejection)) => rejection,
        other => panic!("expected Rejected, got {other:?}"),
    }
}

pub fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

pub fn deposit(client: u16, tx: u32, amount: &str) -> Transaction {
    Transaction::Deposit {
        client: ClientId::new(client),
        tx: TransactionId::new(tx),
        amount: Amount::new(dec(amount)).unwrap(),
    }
}

pub fn withdrawal(client: u16, tx: u32, amount: &str) -> Transaction {
    Transaction::Withdrawal {
        client: ClientId::new(client),
        tx: TransactionId::new(tx),
        amount: Amount::new(dec(amount)).unwrap(),
    }
}

pub fn dispute(client: u16, tx: u32) -> Transaction {
    Transaction::Dispute {
        client: ClientId::new(client),
        tx: TransactionId::new(tx),
    }
}

pub fn resolve(client: u16, tx: u32) -> Transaction {
    Transaction::Resolve {
        client: ClientId::new(client),
        tx: TransactionId::new(tx),
    }
}

pub fn chargeback(client: u16, tx: u32) -> Transaction {
    Transaction::Chargeback {
        client: ClientId::new(client),
        tx: TransactionId::new(tx),
    }
}

/// The account of `client`, or a fresh empty one if it was never saved.
pub fn account(engine: &TestEngine, client: u16) -> Client {
    engine
        .clients()
        .clients
        .get(&ClientId::new(client))
        .copied()
        .unwrap_or_default()
}

pub fn state_of(engine: &TestEngine, tx: u32) -> Option<TransactionState> {
    engine
        .transactions()
        .transactions
        .get(&TransactionId::new(tx))
        .map(|stored| stored.state)
}

/// Asserts an account's balances and lock flag.
#[track_caller]
pub fn assert_account(engine: &TestEngine, client: u16, available: &str, held: &str, locked: bool) {
    let account = account(engine, client);
    assert_eq!(account.available, dec(available), "available");
    assert_eq!(account.held, dec(held), "held");
    assert_eq!(account.locked, locked, "locked");
}
