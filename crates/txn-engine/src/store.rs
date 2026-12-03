//! The storage contract of the engine: the `ClientStore` and
//! `TransactionStore` traits, and the types they hold.
//!
//! The engine only talks to these traits. Implementations live outside this
//! crate (in memory, a database...), so the engine can run in any context.
//! Every operation returns a `Result` because a real backend can fail.

use std::error::Error;
use std::fmt;

use rust_decimal::Decimal;

use super::{ClientId, TransactionId};

/// A client account. `total` is derived, so it can never drift from
/// `available + held`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Client {
    pub available: Decimal,
    pub held: Decimal,
    pub locked: bool,
}

impl Client {
    /// `available + held`, or `None` if the sum overflows `Decimal`.
    /// The engine never saves an account whose total overflows.
    pub fn total(&self) -> Option<Decimal> {
        self.available.checked_add(self.held)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredKind {
    Deposit,
    Withdrawal,
}

/// Dispute state of a stored transaction. See `TransactionState::next` for
/// the allowed transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionState {
    Processed,
    Disputed,
    /// Final: a resolved dispute can't be disputed again.
    Resolved,
    /// Final.
    ChargedBack,
}

/// An operation that moves a transaction through the dispute state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisputeAction {
    Dispute,
    Resolve,
    Chargeback,
}

impl TransactionState {
    /// The dispute state machine: the only place transitions are defined.
    /// Returns `None` when `action` is not allowed from `self`.
    ///
    /// ```text
    /// Processed --dispute--> Disputed --resolve----> Resolved    (final)
    ///                                 --chargeback-> ChargedBack (final)
    /// ```
    pub fn next(self, action: DisputeAction) -> Option<TransactionState> {
        use DisputeAction::*;
        use TransactionState::*;

        match (self, action) {
            (Processed, Dispute) => Some(Disputed),
            (Disputed, Resolve) => Some(Resolved),
            (Disputed, Chargeback) => Some(ChargedBack),
            _ => None,
        }
    }
}

impl fmt::Display for DisputeAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            DisputeAction::Dispute => "dispute",
            DisputeAction::Resolve => "resolve",
            DisputeAction::Chargeback => "chargeback",
        })
    }
}

/// A deposit or withdrawal kept so later dispute/resolve/chargeback rows
/// can refer to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredTransaction {
    pub kind: StoredKind,
    pub client: ClientId,
    pub amount: Decimal,
    pub state: TransactionState,
}

/// Client accounts.
pub trait ClientStore {
    type Error: Error + Send + Sync + 'static;

    fn get(&self, id: ClientId) -> Result<Option<Client>, Self::Error>;
    /// Inserts the client, or replaces it if `id` is already present.
    fn save(&mut self, id: ClientId, client: Client) -> Result<(), Self::Error>;
    /// Every account, one by one (a database can stream them from a cursor).
    fn iter(&self) -> impl Iterator<Item = Result<(ClientId, Client), Self::Error>>;
}

/// Deposits and withdrawals, kept for later disputes.
pub trait TransactionStore {
    type Error: Error + Send + Sync + 'static;

    fn get(&self, id: TransactionId) -> Result<Option<StoredTransaction>, Self::Error>;
    /// Stores `tx` under `id`. Returns `Ok(false)` and leaves the store
    /// unchanged if `id` is already present.
    fn insert(&mut self, id: TransactionId, tx: StoredTransaction) -> Result<bool, Self::Error>;
    /// Updates the dispute state of a stored transaction; nothing else can
    /// change after insertion. Returns `Ok(false)` if `id` is unknown.
    fn set_state(
        &mut self,
        id: TransactionId,
        state: TransactionState,
    ) -> Result<bool, Self::Error>;
}

#[cfg(test)]
mod tests {
    use super::DisputeAction::{self, *};
    use super::TransactionState::{self, *};

    const STATES: [TransactionState; 4] = [Processed, Disputed, Resolved, ChargedBack];
    const ACTIONS: [DisputeAction; 3] = [Dispute, Resolve, Chargeback];

    /// The full table, written out by hand: every (state, action) pair.
    /// Adding a state or an action without updating this table fails the
    /// exhaustiveness check below.
    fn expected(state: TransactionState, action: DisputeAction) -> Option<TransactionState> {
        match (state, action) {
            (Processed, Dispute) => Some(Disputed),
            (Processed, Resolve) => None,
            (Processed, Chargeback) => None,
            (Disputed, Dispute) => None,
            (Disputed, Resolve) => Some(Resolved),
            (Disputed, Chargeback) => Some(ChargedBack),
            (Resolved, Dispute) => None,
            (Resolved, Resolve) => None,
            (Resolved, Chargeback) => None,
            (ChargedBack, Dispute) => None,
            (ChargedBack, Resolve) => None,
            (ChargedBack, Chargeback) => None,
        }
    }

    #[test]
    fn transition_table_matches_spec() {
        for state in STATES {
            for action in ACTIONS {
                assert_eq!(
                    state.next(action),
                    expected(state, action),
                    "{state:?} --{action}-->"
                );
            }
        }
    }

    #[test]
    fn final_states_have_no_outgoing_transition() {
        for state in [Resolved, ChargedBack] {
            for action in ACTIONS {
                assert_eq!(state.next(action), None, "{state:?} --{action}-->");
            }
        }
    }

    #[test]
    fn no_transition_leads_back_to_processed() {
        for state in STATES {
            for action in ACTIONS {
                assert_ne!(
                    state.next(action),
                    Some(Processed),
                    "{state:?} --{action}-->"
                );
            }
        }
    }

    #[test]
    fn every_state_is_reachable_from_processed() {
        let mut reached = vec![Processed];
        let mut frontier = vec![Processed];
        while let Some(state) = frontier.pop() {
            for action in ACTIONS {
                if let Some(next) = state.next(action)
                    && !reached.contains(&next)
                {
                    reached.push(next);
                    frontier.push(next);
                }
            }
        }
        for state in STATES {
            assert!(reached.contains(&state), "{state:?} is unreachable");
        }
    }

    #[test]
    fn a_transaction_is_disputed_at_most_once() {
        // Walk every path from Processed: `Dispute` may appear at most once.
        // The depth guard turns an accidental cycle into a clear failure.
        fn walk(state: TransactionState, disputes: u32, depth: usize) {
            assert!(disputes <= 1, "disputed twice, now {state:?}");
            assert!(
                depth <= STATES.len(),
                "cycle in the state machine at {state:?}"
            );
            for action in ACTIONS {
                if let Some(next) = state.next(action) {
                    walk(next, disputes + u32::from(action == Dispute), depth + 1);
                }
            }
        }
        walk(Processed, 0, 0);
    }
}
