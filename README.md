# pycrdt (Squibler fork)

CRDTs based on [Yrs](https://github.com/y-crdt/y-crdt/tree/main/yrs).

This fork adds `pycrdt.inspect_update` to check a full V1 update, such as the
bytes returned by `doc.get_update()`, without applying it to a document.
It returns an `UpdateDiagnostic` if a nested XML fragment reaches the
configured conflict-visit limit or inspection cannot finish. Otherwise it
returns `None`.

See the [upstream pycrdt documentation](https://y-crdt.github.io/pycrdt) for the
standard API.
