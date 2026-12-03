# Transaction Engine — Implementation

A transaction engine in Rust. It reads a CSV file of transactions, applies them to client accounts, and writes the final state of the accounts as CSV.

## Usage

```
cargo run -- transactions.csv > accounts.csv
```

- The input file path is the first argument.
- Accounts are written as CSV to **stdout**.
- Errors (invalid rows, rejected transactions) are written to **stderr**, which keeps the CSV output clean. They go through a buffer, because Rust's stderr is unbuffered and a big input can produce millions of them, so they appear in batches rather than line by line. A failure to write to stderr is ignored and doesn't stop processing.
- Exit code `1` if the argument is missing, the file can't be opened, the input is refused (unreadable, or its header lacks a required column), a store operation fails, or writing the output fails. Otherwise `0`, including when some rows were skipped.

## Architecture

A Cargo workspace with three library crates and the binary:

```
Cargo.toml              # workspace + binary package
crates/
  txn-engine/           # deps: rust_decimal
    src/lib.rs          # ids, Transaction, Engine, Outcome, StorageError
    src/amount.rs       # Amount: a validated deposit/withdrawal amount
    src/decide.rs       # the rules as a pure function: needs, decide,
                        # View, Effects, Rejection
    src/store.rs        # storage contract: store traits, Client,
                        # StoredTransaction, state machine
  txn-memstore/         # deps: txn-engine, rustc-hash
    src/lib.rs          # InMemoryClientStore, InMemoryTransactionStore
  txn-csv/              # deps: txn-engine, csv, serde, rust_decimal
    src/reader.rs       # read_transactions, InputError, ParseError
    src/writer.rs       # write_clients, WriteError
src/main.rs             # binary: wires reader -> engine -> writer
```

| Crate | Role |
|---|---|
| `txn-engine` | Domain types, the storage contract (store traits and the types they hold), dispute state machine, processing rules. Knows nothing about CSV, I/O or how data is stored. |
| `txn-memstore` | In-memory implementations of the store traits. One possible backend among others (a database backend would be another crate). |
| `txn-csv` | Streams the input CSV into `Transaction` values, and writes client accounts as CSV. |
| `transaction_engine` (binary) | Chooses the backend (in-memory), opens the file, runs every transaction through the engine, writes the output, and decides how errors are reported. |

Dependencies point one way: every other crate depends on `txn-engine`, never the reverse, and `txn-memstore` and `txn-csv` don't know about each other. The engine defines the traits it needs, and backends implement them. Shared versions are declared once in `[workspace.dependencies]`. Only `txn-csv` enables `rust_decimal`'s `serde-with-str` feature.

Everything is synchronous for now.

## Input

### Format

```
type, client, tx, amount
deposit, 1, 1, 1.0
withdrawal, 1, 4, 1.5
dispute, 1, 1,
```

| Column | Type | Notes |
|---|---|---|
| `type` | text | `deposit`, `withdrawal`, `dispute`, `resolve`, `chargeback` (lowercase) |
| `client` | `u16` | Client ID |
| `tx` | `u32` | Transaction ID |
| `amount` | decimal, strictly positive, at most 4 decimal places | Required for `deposit` and `withdrawal`, must be empty for the other types |

### Parsing rules

- **Streaming**: the file is read row by row and never loaded in full. The `csv` reader has its own buffer, so there's no extra `BufReader`.
- **Whitespace**: spaces around values are trimmed (`deposit, 1, 1, 1.0`).
- **Variable column count**: an empty or missing `amount` column is accepted.
- **Exact amounts**: `amount` is parsed from the text straight into a `Decimal`, never through a float.
- **Missing amount**: a `deposit` or `withdrawal` without an amount is an error (`tx N: missing amount`).
- **Invalid amount**: a `deposit` or `withdrawal` amount that is zero, negative, or has more than 4 decimal places is an invalid row (`tx N: amount must be positive, got -2.0`, `tx N: amount has more than 4 decimal places: 1.23456`). Trailing zeros don't count: `1.00000` is accepted.
- **Unexpected amount**: a `dispute`, `resolve` or `chargeback` with an amount (even `0`) is an invalid row (`tx N: unexpected amount on a dispute`). An empty amount column is fine.
- **Header checked first**: the header is read before any row. If it can't be read (the path is a directory, the content isn't text) or lacks `type`, `client` or `tx`, the whole input is refused with an `InputError`: one message on stderr, no output, exit code `1`. Column names are matched exactly (lowercase), in any order, and extra columns are allowed. `amount` is not required in the header, because a file holding only disputes, resolves and chargebacks is valid without it. An empty file, a file without a header row and a file using another delimiter are all refused this way.
- **Invalid row** (unknown type, invalid or out-of-range number, missing column): the row is reported on stderr and skipped, and reading continues.

The shape of a CSV row (`CsvRecord`) is private to the parser, so the engine depends on neither serde nor the CSV format.

## Domain types

### Identifiers

`ClientId(u16)` and `TransactionId(u32)` are distinct types. They are built with `ClientId::new` and `TransactionId::new`, and the compiler stops you from passing one where the other is expected. They can be copied, compared, sorted and used as map keys, and they display as the plain number.

### Transaction

```rust
enum Transaction {
    Deposit    { client, tx, amount },
    Withdrawal { client, tx, amount },
    Dispute    { client, tx },
    Resolve    { client, tx },
    Chargeback { client, tx },
}
```

The amount is a required `Amount` on `Deposit` and `Withdrawal`, and absent from the other variants.

### Amount

`Amount` wraps a `Decimal` that is strictly positive and has at most 4 decimal places (`Amount::MAX_DECIMALS`). The only way to build one is `Amount::new`, which returns an `AmountError` (`NotPositive` or `TooManyDecimals`) otherwise. The value is kept as given, so `1.0` still displays as `1.0`.

Amounts are validated once, where input enters the system: the CSV reader turns an `AmountError` into an invalid row. The engine can't receive a bad amount, so it has no amount check of its own. Stored transactions keep a plain `Decimal`, which a database column maps to directly.

## Stores

Everything is passed by value: no method returns a reference. The traits and the types they hold are defined in `crates/txn-engine/src/store.rs`. The implementations live in other crates.

### Client

| Field | Type |
|---|---|
| `available` | `Decimal` |
| `held` | `Decimal` |
| `locked` | `bool` |

- `total()` is computed (`available + held`), never stored. It returns `Option<Decimal>`: `None` if the sum overflows. The engine never saves an account whose total overflows, so for accounts written by the engine it is always `Some`.
- A new account starts at zero and unlocked.

### Stored transaction

`StoredTransaction`: `kind` (`Deposit` or `Withdrawal`), `client`, `amount`, `state`.

Both deposits **and** withdrawals are stored. Once inserted, only the `state` can change.

### Traits

Every operation returns a `Result`, because a real backend (e.g. a database) can fail. Each trait has an associated `type Error: Error + Send + Sync + 'static`.

**`ClientStore`**
- `get(id) -> Result<Option<Client>, Error>`
- `save(id, client) -> Result<(), Error>`: inserts the account, or replaces the existing one
- `iter() -> impl Iterator<Item = Result<(ClientId, Client), Error>>`: every account, one by one, so a backend can stream them

**`TransactionStore`**
- `get(id) -> Result<Option<StoredTransaction>, Error>`
- `insert(id, tx) -> Result<bool, Error>`: `Ok(false)` if the ID already exists, without overwriting the original
- `set_state(id, state) -> Result<bool, Error>`: `Ok(false)` if the ID is unknown

### Implementations

`txn-memstore` provides `InMemoryClientStore` and `InMemoryTransactionStore`, both backed by `FxHashMap`. They can't fail, so their error type is `Infallible`. Iteration order is the same from one run to the next, but it isn't sorted.

## Engine

### Pure core: `decide`

The rules are a pure function in `crates/txn-engine/src/decide.rs`. Processing a transaction takes three steps, and only the caller does I/O:

1. **`needs(&transaction) -> Needs`** names what to load: the client's account and one stored transaction. For a deposit or withdrawal, that's its own ID, to detect a duplicate. For a dispute, resolve or chargeback, it's the deposit being referred to.
2. **`decide(&transaction, &view) -> Result<Effects, Rejection>`** checks the rules against the loaded `View` (`client` and `transaction`, each `None` if not found). It does no I/O, and the same input always gives the same result.
3. **The caller writes the `Effects`**: the account after the transaction, and one `TransactionChange` on one transaction ID. That's either `Insert` for a deposit or withdrawal, or `SetState` for a dispute action.

An application with a database loads the two rows (locking them), calls `decide`, and writes the effects in one database transaction. That makes processing atomic, and the engine stays synchronous and free of storage code.

### `Engine`: a caller for the store traits

`Engine<C: ClientStore, T: TransactionStore>` runs those three steps against any implementation of the two traits.

`process(transaction) -> Result<Outcome, StorageError>`:
- **`Ok(Outcome::Applied(effects))`**: the transaction was applied, and `effects` is exactly what was written.
- **`Ok(Outcome::Rejected(rejection))`**: the transaction was refused, and **nothing was written**. This is a normal outcome, not an error: `main` writes it to stderr and moves on to the next row.
- **`Err(StorageError)`**: a store operation failed. That is a problem with the backend, not the transaction, so `main` stops with exit code `1`.

`Engine` writes the transaction change, then the account, as two separate store calls. That's atomic with the in-memory stores, which can't fail, but not with a fallible backend (see the open questions). If a write contradicts what was read, for example an `insert` finding the ID already taken, `Engine` returns a `StorageError`, since only another writer sharing the store could cause it.

### Rules

| Transaction | Conditions | Effect |
|---|---|---|
| `deposit` | account not locked, new ID | `available += amount`, transaction stored |
| `withdrawal` | account not locked, `available >= amount`, new ID | `available -= amount`, transaction stored |
| `dispute` | see below, state `Processed` | `available -= amount`, `held += amount`, state `Disputed` |
| `resolve` | see below, state `Disputed` | `held -= amount`, `available += amount`, state `Resolved` |
| `chargeback` | see below, state `Disputed` | `held -= amount`, account locked, state `ChargedBack` |

For `dispute`, `resolve` and `chargeback`, the engine checks the following in order and stops at the first failure:

1. the client's account is not locked
2. the transaction exists
3. it belongs to the client named on the row
4. it is a deposit (disputes on withdrawals are rejected)
5. it is in the required state

### Transaction states

```
Processed --dispute--> Disputed --resolve----> Resolved    (final)
                                --chargeback-> ChargedBack (final)
```

A transaction can be disputed at most once: after a resolve or a chargeback, any further dispute, resolve or chargeback on it is rejected.

The transitions are defined in one place, `TransactionState::next(action) -> Option<TransactionState>` in `crates/txn-engine/src/store.rs`, as a `match` on `(state, action)` that returns `None` for anything not allowed. `DisputeAction` (`Dispute`, `Resolve`, `Chargeback`) names the operations. The engine asks `next` for the new state and only handles the balance changes. `set_state` itself doesn't validate transitions; it relies on the engine going through `next`.

### Arithmetic

All balance arithmetic uses checked operations (`checked_add` / `checked_sub`), because `Decimal`'s `+` and `-` panic on overflow, which would crash the whole run on one bad row. A transaction whose new `available`, `held` or total would overflow is rejected with `Rejection::Overflow`, like any other rejected transaction. New balances are computed before anything is written, so an overflow leaves the stores unchanged.

### Locked account

Every transaction on a locked account is rejected.

### Rejections (`Rejection`)

| Variant | Message |
|---|---|
| `AccountLocked` | `client N: account is locked` |
| `DuplicateTransaction` | `tx N: duplicate transaction ID` |
| `InsufficientFunds` | `tx N: insufficient funds for client N` |
| `UnknownTransaction` | `tx N: unknown transaction` |
| `ClientMismatch` | `tx N: does not belong to client N` |
| `NotDisputable` | `tx N: only deposits can be disputed` |
| `InvalidTransition` | `tx N: cannot <action> a transaction in state X` |
| `Overflow` | `tx N: balance would overflow` |

## Output

```
client,available,held,total,locked
2,2.0000,0.0000,2.0000,false
1,1.5000,0.0000,1.5000,false
```

- One row per client, in the client store's iteration order: the same on every run, but not sorted by client ID.
- `write_clients` takes the store's fallible iterator. If reading an account fails, writing stops with `WriteError::Store`. A CSV write failure is `WriteError::Csv`. An account whose total overflows (which the engine never produces) stops writing with `WriteError::TotalOverflow`.
- The 4 decimals are padded by hand rather than with `format!("{:.4}")`, which panics on very large values in `rust_decimal`.
- Amounts have exactly 4 decimal places. `Amount` guarantees the input has at most 4, so formatting never changes a value.
- The `csv` writer has its own 8 KB buffer, so there's no extra `BufWriter`. It is flushed explicitly at the end so write errors are reported.

## Testing

```
cargo test --workspace
```

### Engine

The engine is tested in three layers. All of them live in `txn-engine` and use small test stores (`crates/txn-engine/tests/common/mod.rs`) instead of `txn-memstore`, because `txn-memstore` depends on the engine. The test stores expose their contents so tests can inspect and snapshot them, and can be set to fail on every operation to exercise `StorageError`. The helpers `apply` and `reject` process a transaction and assert it was applied or rejected.

**1. Transition table** (`crates/txn-engine/src/store.rs`, unit tests). Checks `TransactionState::next` against a hand-written table of all 12 `(state, action)` pairs, and checks structural properties of the state machine:
- final states have no outgoing transition
- no transition leads back to `Processed`
- every state is reachable from `Processed`
- no path disputes a transaction twice, and there is no cycle

**`Amount`** (`crates/txn-engine/src/amount.rs`, unit tests): positive amounts with up to 4 decimals are accepted and kept as given; zero, negative amounts and more than 4 decimals are rejected.

**2. Scenarios** (`crates/txn-engine/tests/scenarios.rs`). One test per engine rule: each transaction type's normal effect, every rejection reason (funds, duplicate ID, overflow of `available` or of the total, unknown transaction, wrong client, withdrawal dispute, invalid transition, locked account), and storage failures from either store.

**3. Invariants** (`crates/txn-engine/tests/invariants.rs`, with `proptest`). 1000 random sequences of up to 59 transactions, over 3 clients and 12 transaction IDs so they collide and go through disputes. The generator is steered so sequences reach the deep states: 9 rows out of 10 name the client that owns the transaction ID, and deposits are the most frequent type while chargebacks are the rarest. Wrong clients and unknown IDs still occur, so every rejection stays covered. Amounts are always valid, since `Amount` can't hold anything else. After **every** step:
- a rejected transaction left both stores unchanged
- a successful step wrote exactly the returned `Effects`: the account as given, no other account, and the given change to that transaction
- a successful step changed exactly one stored transaction: a new one inserted as `Processed`, or an existing one moved by exactly the transition `next` allows
- stored transactions are never removed, and their kind, client and amount never change
- each account's `held` equals the sum of its disputed deposits, and is never negative
- each account's total equals its deposits not charged back minus its withdrawals
- an account is locked if and only if one of its deposits was charged back
- withdrawals never leave `Processed`, and stored amounts are always positive

Layers 1 and 3 complement each other: layer 3 uses `next` as its reference, so it checks the engine **follows** the state machine, and layer 1 checks the state machine **is** the one described in this document. I checked that the tests catch planted bugs. A resolve that doesn't release funds, a chargeback that doesn't lock, and a resolve that returns to `Processed` were each caught.

### Stores and CSV

`txn-memstore` and `txn-csv` have no special logic, so they have basic unit tests only:
- **`txn-memstore`**: get, save and replace, listing every account, insert and duplicate insert (the original is kept), and `set_state` (only the state changes, `false` for an unknown ID).
- **`txn-csv` reader**: every transaction type with whitespace, exact amounts (no float round-trip), a missing amount on a deposit or withdrawal, an invalid amount (zero, negative, more than 4 decimals), an amount on a dispute, resolve or chargeback, and an invalid row that doesn't stop reading. `read_transactions` takes a `File`, so these tests write their input to temporary files.
- **`txn-csv` writer**: header and rows with 4 decimals and the computed total, the header alone when there are no clients, and a store error that stops writing. The writer takes any `Write`, so these tests write to a `Vec<u8>`.

## Performance

In release mode, on an Apple Silicon laptop:

| Input | Time | Memory |
|---|---|---|
| 1 million deposits (27 MB) | 0.2 s | 107 MB |
| 10 million mixed rows (310 MB): 5.6M deposits, 2.5M withdrawals, 1.4M disputes, 500k resolves, 2k chargebacks, over 65,535 clients, with about 1 million rejected rows | 2.6–3.0 s | 850 MB |

The 10M-row output was checked against an independent reference model of the rules (written in Python, with integer amounts): same accounts, same number of rejections.

- **The file is streamed**, so its size doesn't matter. Memory comes from the transaction store, which keeps every deposit and withdrawal so a later dispute can find it: about 106 bytes per stored transaction.
- **Error output was the bottleneck.** Before stderr was buffered, the 10M-row run took 10.2 s, of which 6.8 s was system time: one write call per error line.

## Fault handling: out of scope

The program doesn't handle faults: there are no retries, timeouts, backoff or reconnection. Any `StorageError` stops the run with exit code `1`. With in-memory stores this is enough, because they can't fail.

A real implementation, with a database or a network in the loop, would need all of that. Retries, timeouts and connection pools belong in an async layer around the engine (e.g. on `tokio`), which this project deliberately doesn't have. The engine is ready for it: `decide` is pure and synchronous, so an async service loads the rows, calls `decide`, and writes the `Effects` in one database transaction. A failed write can then be retried as a whole, without the engine knowing.

## Open questions

Edge cases still to discuss:

- **Atomicity with a real backend**: a deposit or withdrawal writes to both stores (`insert` then `save`), and a dispute action calls `set_state` then `save`. If the second write fails, the first one stays, and the stores disagree. The in-memory stores can't fail, so this only matters for a fallible backend. Such a backend should call `decide` directly and write the `Effects` in one database transaction, rather than go through `Engine`. Concurrent writers also need the loaded rows locked (or versioned) between the read and the write.

- **Negative `available`**: disputing a deposit whose money has already been withdrawn can make `available` negative.
- **Case**: `DEPOSIT` is rejected.
- **Extra columns**: silently ignored.
- **Unclosed quotes**, **I/O error partway through reading**: not checked.
