# pycrdt (Squibler fork)

CRDTs based on [Yrs](https://github.com/y-crdt/y-crdt/tree/main/yrs).

Squibler maintains this fork to check saved documents before opening them.
It adds `pycrdt.has_fragment_conflict`, which inspects a complete V1 snapshot
for expensive conflict resolution in nested XML fragments without applying the
update. Squibler uses the result to decide when to restore a document from its
JSON snapshot.

See the [upstream pycrdt documentation](https://y-crdt.github.io/pycrdt) for the
standard API.
