# On architecture :
I split the engine with the logic and how data is provided, exposed and stored, the state machine needs to be easy to audit and test.

we could have a database instead of simple in-memory stores, that could complexity the treatment as operations can fail and impact data consistency, we would need a transaction to do operations on transactions and clients in the same move.

data could be streamed from a socket instead of hard disk per example, csv is doing buffered reading, we don't need to read the full file at once.

this approach is adapted for local processing but the engine could be moved into easily into a stateless component that could process the transactions in different contexts, separating data, computation and side effects makes it easier to reason in more complicated cases.

the approach is monothread, we could mmap the entire file and have multiple threads working on different areas, but the ordering is important for the same client, the parallel treatment that we could have would be sharded by client, it's not worth the overhead I think.

# Libraries choice
- csv and serde are the default rust ecosystem choices to process csv, we don't need a custom approach for this type of data.
- rustdecimal allows to manipulate fractional values without the inconvenient of floats (slower but here computation is not the bottleneck at all)
- rustc-hash allows to have better performance for these keys and is deterministic (better for testing), the safety provided by the siphash is not revelant here.

# limits

- the memory usage grows because of the in-mem store, hashmaps are not compact, for clients with 2^16 different ids it's ok, but for transactions with 2^32, it is not, it would eat hundreds of GB
we would need to deport storage from ram to disk (homemade tool )
 
# in the case of TCP
If we were receiving the data by the network, we would probably have multiple instances running in parallel and database(s) to keep the state, the transactions processed could be sharded by user, the logic could be moved into a program running asynchronous operations, as most of the work would actually be I/O. 
Many approaches can be used to process the transactions, the most important is that the logic is adaptable to different environments.

# testing

A lot of bad states are impossible by construction because of the rust type system.

state machines are the easiest abstractions to reason on, that's why I chose it, if the situation was more complicated we could use formal verification to validate our approach (such as turning rust code into lean and perform checks).

the csv and memstore aspects don't require extensive testing, it would be testing libraries.
