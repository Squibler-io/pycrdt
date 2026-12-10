from enum import StrEnum

from ._pycrdt import get_state as _get_state
from ._pycrdt import get_update as _get_update
from ._pycrdt import inspect_update as _inspect_update
from ._pycrdt import merge_updates as _merge_updates


def get_state(update: bytes) -> bytes:
    """
    Returns a state from an update.

    Args:
        update: The update from which to get the state.

    Returns:
        The state corresponding to the update.
    """
    return _get_state(update)


def get_update(update: bytes, state: bytes) -> bytes:
    """
    Returns an update consisting of all changes from a given update which have not
    been seen in the given state.

    Args:
        update: The update from which to get all missing changes in the given state.
        state: The state from which to get missing changes that are in the given update.

    Returns:
        The changes from the given update not present in the given state.
    """
    return _get_update(update, state)


def merge_updates(*updates: bytes) -> bytes:
    """
    Returns an update consisting of a combination of all given updates.

    Args:
        updates: The updates to merge.

    Returns:
        The merged updates.
    """
    return _merge_updates(updates)


class UpdateDiagnostic(StrEnum):
    FRAGMENT_CONFLICT_LIMIT_REACHED = "fragment_conflict_limit_reached"
    CLOCK_OVERFLOW = "clock_overflow"
    WORK_LIMIT_EXCEEDED = "work_limit_exceeded"
    NESTING_LIMIT_EXCEEDED = "nesting_limit_exceeded"
    UNRESOLVED_DEPENDENCY = "unresolved_dependency"
    UNAVAILABLE_BLOCK_BOUNDARY = "unavailable_block_boundary"
    INVALID_UPDATE = "invalid_update"


def inspect_update(
    update: bytes, *, limit: int = 200_000, max_work: int = 1_000_000
) -> UpdateDiagnostic | None:
    """Inspect a complete V1 update without applying it.

    Return a diagnostic if a nested XML fragment reaches the per-fragment
    visit limit or inspection cannot finish. Return None otherwise.
    max_work is shared across decoding and modeled conflict visits.
    """
    finding = _inspect_update(update, limit=limit, max_work=max_work)
    return None if finding is None else UpdateDiagnostic(finding)
