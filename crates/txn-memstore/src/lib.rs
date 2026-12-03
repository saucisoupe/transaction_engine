//! In-memory implementations of the `txn-engine` store traits, backed by
//! `FxHashMap` (deterministic iteration order across runs). They can't fail,
//! so their error type is `Infallible`.

use std::collections::hash_map::Entry;
use std::convert::Infallible;

use rustc_hash::FxHashMap;
use txn_engine::store::{
    Client, ClientStore, StoredTransaction, TransactionState, TransactionStore,
};
use txn_engine::{ClientId, TransactionId};

#[derive(Debug, Default)]
pub struct InMemoryClientStore {
    clients: FxHashMap<ClientId, Client>,
}

impl ClientStore for InMemoryClientStore {
    type Error = Infallible;

    fn get(&self, id: ClientId) -> Result<Option<Client>, Self::Error> {
        Ok(self.clients.get(&id).copied())
    }

    fn save(&mut self, id: ClientId, client: Client) -> Result<(), Self::Error> {
        self.clients.insert(id, client);
        Ok(())
    }

    fn iter(&self) -> impl Iterator<Item = Result<(ClientId, Client), Self::Error>> {
        self.clients.iter().map(|(id, client)| Ok((*id, *client)))
    }
}

#[derive(Debug, Default)]
pub struct InMemoryTransactionStore {
    transactions: FxHashMap<TransactionId, StoredTransaction>,
}

impl TransactionStore for InMemoryTransactionStore {
    type Error = Infallible;

    fn get(&self, id: TransactionId) -> Result<Option<StoredTransaction>, Self::Error> {
        Ok(self.transactions.get(&id).copied())
    }

    fn insert(&mut self, id: TransactionId, tx: StoredTransaction) -> Result<bool, Self::Error> {
        Ok(match self.transactions.entry(id) {
            Entry::Occupied(_) => false,
            Entry::Vacant(slot) => {
                slot.insert(tx);
                true
            }
        })
    }

    fn set_state(
        &mut self,
        id: TransactionId,
        state: TransactionState,
    ) -> Result<bool, Self::Error> {
        Ok(match self.transactions.get_mut(&id) {
            Some(tx) => {
                tx.state = state;
                true
            }
            None => false,
        })
    }
}

#[cfg(test)]
mod tests {
    use rust_decimal::Decimal;
    use txn_engine::store::StoredKind;

    use super::*;

    fn client(available: i64) -> Client {
        Client {
            available: Decimal::new(available, 0),
            held: Decimal::ZERO,
            locked: false,
        }
    }

    fn stored(amount: i64) -> StoredTransaction {
        StoredTransaction {
            kind: StoredKind::Deposit,
            client: ClientId::new(1),
            amount: Decimal::new(amount, 0),
            state: TransactionState::Processed,
        }
    }

    #[test]
    fn client_store_get_save_replace() {
        let mut store = InMemoryClientStore::default();
        let id = ClientId::new(1);
        assert_eq!(store.get(id), Ok(None));
        store.save(id, client(5)).unwrap();
        assert_eq!(store.get(id), Ok(Some(client(5))));
        store.save(id, client(7)).unwrap();
        assert_eq!(store.get(id), Ok(Some(client(7))));
    }

    #[test]
    fn client_store_iter_returns_every_account() {
        let mut store = InMemoryClientStore::default();
        for id in 1..=3 {
            store.save(ClientId::new(id), client(id.into())).unwrap();
        }
        let mut all: Vec<_> = store.iter().map(Result::unwrap).collect();
        all.sort_by_key(|(id, _)| *id);
        assert_eq!(
            all,
            vec![
                (ClientId::new(1), client(1)),
                (ClientId::new(2), client(2)),
                (ClientId::new(3), client(3)),
            ]
        );
    }

    #[test]
    fn transaction_store_insert_and_get() {
        let mut store = InMemoryTransactionStore::default();
        let id = TransactionId::new(1);
        assert_eq!(store.get(id), Ok(None));
        assert_eq!(store.insert(id, stored(5)), Ok(true));
        assert_eq!(store.get(id), Ok(Some(stored(5))));
    }

    #[test]
    fn transaction_store_duplicate_insert_keeps_original() {
        let mut store = InMemoryTransactionStore::default();
        let id = TransactionId::new(1);
        store.insert(id, stored(5)).unwrap();
        assert_eq!(store.insert(id, stored(9)), Ok(false));
        assert_eq!(store.get(id), Ok(Some(stored(5))));
    }

    #[test]
    fn transaction_store_set_state() {
        let mut store = InMemoryTransactionStore::default();
        let id = TransactionId::new(1);
        assert_eq!(store.set_state(id, TransactionState::Disputed), Ok(false));
        store.insert(id, stored(5)).unwrap();
        assert_eq!(store.set_state(id, TransactionState::Disputed), Ok(true));
        let after = store.get(id).unwrap().unwrap();
        assert_eq!(after.state, TransactionState::Disputed);
        assert_eq!(after.amount, stored(5).amount, "only the state changes");
    }
}
