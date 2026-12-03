# Technical approach

## Architecture

I separated the engine's logic from how data is provided, exposed and stored, because the state machine needs to be easy to audit and test.

The rules are a pure function, `decide`: it takes a transaction and the current state (the client's account and the referenced transaction), and returns the changes to write, or a rejection. It does no I/O, so the engine is effectively stateless and can be moved into different contexts: a CLI, a service, a queue consumer. Separating data, computation and side effects makes it easier to reason about more complicated cases.

We could use a database instead of the in-memory stores. Database operations can fail, and a deposit writes both a transaction and an account, so both writes must happen together. Because `decide` returns the changes instead of writing them, a database caller can load the rows, call `decide`, and write the result in a single database transaction.

The input is streamed: the `csv` reader is buffered, so the file is never read in full. Data could also come from a socket instead of a file; `read_transactions` would only need to take any `Read` instead of a `File`.

Processing is single-threaded. We could mmap the file and have several threads work on different parts, but transactions of the same client must be processed in order, so parallel processing would have to be sharded by client. That works well with these rules: a dispute must name the client that owns the transaction, so every row touching a transaction goes to the same shard. The only cross-shard check is duplicate transaction IDs, since IDs are unique across all clients. On 10 million rows the run takes about 3 seconds, so I don't think the overhead is worth it.

## Libraries

- **`csv` and `serde`** are the standard choices in the Rust ecosystem for CSV; this data doesn't need a custom parser.
- **`rust_decimal`** handles fractional amounts exactly, without the rounding problems of floats. It's slower than floats, but computation is not the bottleneck at all.
- **`rustc-hash`** is faster for these small integer keys, and its iteration order is the same from one run to the next, so the output is reproducible. The protection SipHash gives against malicious keys isn't relevant for a local input file.

## Limits

### Memory

Memory grows with the number of stored transactions: about 106 bytes per deposit or withdrawal with the in-memory `HashMap`s (850 MB for 8 million). Clients are fine, since there are at most 2¹⁶ of them, but transaction IDs go up to 2³², which would take around 450 GB.

### We can't free memory by evicting transactions

Nothing in the rules lets us drop a stored transaction:

- **A dispute can target any past deposit, with no time limit.** If a deposit were evicted, a later dispute on it would fail as "unknown transaction", and the final balances would change. Eviction would change the results, not just the performance.
- **Every ID must stay reserved.** Transaction IDs are unique across all clients, so even a withdrawal, which can't be disputed, must be remembered so that a later deposit reusing its ID is rejected.
- **Final transactions still matter.** A resolved or charged-back deposit can't be disputed again, and rejecting that needs its state.

So we can't drop records, but we can store less per record:

1. **Keep only the ID for most transactions.** Withdrawals and finished deposits (`Resolved`, `ChargedBack`) only need "this ID is used, and it's final". A bitmap over all 2³² IDs takes a fixed 512 MB, or much less with a compressed bitmap (Roaring) when IDs are clustered. Only deposits that are still `Processed` or `Disputed` need the full record: client, amount and state, about 24 bytes.
2. **Use a more compact layout.** A sorted or ID-indexed layout gets close to those 24 bytes, instead of about 106 with a `HashMap`.
3. **Move cold data to disk.** An embedded key-value store (RocksDB, SQLite) behind the `TransactionStore` trait, with recent transactions cached in memory. The engine doesn't change.
4. **Real eviction needs a business rule**, not an engineering trick. Card networks, for example, only accept disputes within a fixed window (around 120 days). With such a rule and a timestamp on each row, which our input doesn't have, deposits older than the window could be dropped, keeping only their ID. That is a product decision.

## Receiving transactions over the network

If the data came over the network, we would probably run several instances in parallel, with one or more databases to keep the state, and shard the transactions by client. The code around the engine would become asynchronous, since most of the work would be I/O. Retries, timeouts and connection handling would live in that async layer, around `decide`, which stays synchronous.

Many approaches are possible; what matters most is that the logic can be adapted to different environments.

## Testing

A lot of bad states are impossible by construction thanks to Rust's type system: client and transaction IDs can't be mixed up, an `Amount` is always positive with at most 4 decimals, and a dispute can't carry an amount.

State machines are the easiest abstractions to reason about, which is why I chose one for disputes. Its transitions are defined in one place and tested against a hand-written table. On top of that, property-based tests (`proptest`) run thousands of random transaction sequences and check invariants after every step: money is conserved, `held` equals the sum of disputed deposits, and a rejected transaction changes nothing. A 10-million-row run was also checked against an independent reference model.

If the situation were more complicated, we could use formal verification. For example, Kani, a model checker for Rust, could prove the state machine and the balance arithmetic for all inputs within given bounds. Translating the Rust code into Lean (with Aeneas) would allow full proofs.

The in-memory stores have no logic of their own, so they only need basic tests: deeper tests would mostly be testing the standard library. The CSV crate has a few rules of its own: amount validation and no amount on dispute rows are tested, but the header check isn't yet.
