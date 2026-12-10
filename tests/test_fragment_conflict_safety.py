"""Boundary and robustness checks for the native detector's Python entry point."""

from concurrent.futures import ThreadPoolExecutor
from random import Random

import pytest
from pycrdt import Doc, Map, Text, UpdateDiagnostic, XmlFragment, inspect_update


def test_budget_is_shared_by_fragment_walks():
    doc = Doc(client_id=1)
    doc["map"] = Map({"a": XmlFragment(), "b": XmlFragment()})
    base = doc.get_update()
    for client in (2, 3, 4):
        peer = Doc(client_id=client)
        peer.apply_update(base)
        fragments = peer.get("map", type=Map)
        for key in ("a", "b"):
            fragments[key].children.append("x")
        doc.apply_update(peer.get_update())

    # 4 client groups + 14 blocks + 2 forward visits in each fragment.
    update = doc.get_update()
    assert inspect_update(update, limit=3, max_work=21) is UpdateDiagnostic.WORK_LIMIT_EXCEEDED
    assert inspect_update(update, limit=3, max_work=22) is None


def test_json_values_consume_budget():
    doc = Doc(client_id=1)
    text = doc.get("text", type=Text)
    text.insert_embed(0, {"name": "x" * 64})
    update = doc.get_update()
    assert inspect_update(update, max_work=16) is UpdateDiagnostic.WORK_LIMIT_EXCEEDED
    assert inspect_update(update) is None


def test_clock_arithmetic_boundary():
    # A single deletion range ending exactly at the maximum representable end.
    start = bytes.fromhex("fe ff ff ff 0f")  # u32::MAX - 1
    header = bytes([0, 1, 1, 1])
    assert inspect_update(header + start + bytes([1])) is None
    assert inspect_update(header + start + bytes([2])) is UpdateDiagnostic.CLOCK_OVERFLOW


def test_reject_out_of_range_structural_integer():
    # Client group count just outside the V1 u32 domain.
    assert inspect_update(bytes.fromhex("80 80 80 80 10 00")) is UpdateDiagnostic.INVALID_UPDATE


@pytest.mark.parametrize("mutable", [bytearray, memoryview])
def test_detector_requires_immutable_bytes(mutable):
    with pytest.raises(TypeError):
        inspect_update(mutable(bytearray([0, 0])))


def test_parallel_calls_do_not_share_state():
    data = Doc({"m": Map({"k": "v"})}).get_update()

    def inspect(budget):
        return inspect_update(data, max_work=budget)

    with ThreadPoolExecutor(max_workers=4) as pool:
        assert list(pool.map(inspect, [64, 0] * 32)) == [None, UpdateDiagnostic.WORK_LIMIT_EXCEEDED] * 32


def test_bounded_decoder_smoke():
    # Exercise raw input and edits to encoder-produced seeds.
    rng = Random(70618)
    doc = Doc(client_id=7)
    doc["m"] = Map({"sample": [1, True, {"nested": "é"}], "f": XmlFragment()})
    doc.get("m", type=Map)["f"].children.append("Hello")
    text = doc.get("t", type=Text)
    text.insert_embed(0, {"attachment": 17})
    text += "abcd"
    del text[2]
    seed = doc.get_update()
    for _ in range(512):
        edited = bytearray(seed)
        edited[rng.randrange(len(edited))] ^= 1 << rng.randrange(8)
        for data in (bytes(edited), rng.randbytes(rng.randrange(65))):
            result = inspect_update(data, limit=16, max_work=256)
            assert result is None or isinstance(result, UpdateDiagnostic)


def test_partial_update_with_missing_prefix():
    original = Doc(client_id=7)
    original.get("text", type=Text).insert(0, "abc")
    base_state = original.get_state()
    peer = Doc(client_id=1)
    peer.apply_update(original.get_update())

    # The delta contains a later clock from client 7, but the text item
    # referenced by client 1 still exists only in the omitted prefix.
    original["metadata"] = Map({"tag": "v"})
    peer.get("text", type=Text).insert(3, "!")
    original.apply_update(peer.get_update())
    assert inspect_update(original.get_update(base_state)) is UpdateDiagnostic.UNRESOLVED_DEPENDENCY
