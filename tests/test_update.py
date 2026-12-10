import math

import pytest
from pycrdt import (
    Doc,
    Map,
    Text,
    XmlFragment,
    get_state,
    get_update,
    has_fragment_conflict,
    merge_updates,
)


def test_update():
    data0 = Map({"key0": "val0"})
    doc0 = Doc()
    doc0["data"] = data0

    data1 = Map({"key1": "val1"})
    doc1 = Doc()
    doc1["data"] = data1

    update0 = doc0.get_update()
    update1 = doc1.get_update()

    del doc0
    del doc1
    state0 = get_state(update0)
    state1 = get_state(update1)

    update01 = get_update(update0, state1)
    update10 = get_update(update1, state0)

    # sync clients
    update0 = merge_updates(update0, update10)
    update1 = merge_updates(update1, update01)
    assert update0 == update1

    doc0 = Doc()
    data0 = doc0.get("data", type=Map)
    doc0.apply_update(update0)
    doc1 = Doc()
    data1 = doc1.get("data", type=Map)
    doc1.apply_update(update1)

    assert data0.to_py() == data1.to_py() == {"key0": "val0", "key1": "val1"}


def test_update_transaction():
    doc0 = Doc()
    text0 = doc0.get("test", type=Text)
    text0 += "Hello"

    update0 = doc0.get_update()

    text0 += " World!"
    update1 = doc0.get_update()
    del doc0

    doc1 = Doc()
    with doc1.transaction():
        doc1.apply_update(update0)
        doc1.apply_update(update1)

    assert str(doc1.get("test", type=Text)) == "Hello World!"


def test_merge_updates_invalid():
    with pytest.raises(TypeError):
        merge_updates("not an update")  # type: ignore[arg-type]

    with pytest.raises(ValueError) as excinfo:
        merge_updates(b"\xff")
    assert str(excinfo.value) == "Cannot merge updates"


def test_whole_numbers_encode_as_lib0_integers():
    # lib0 Any tags: 125 integer (varint), 124 float32, 123 float64. Yjs writes every
    # whole number up to 31 bits as an integer, whether it was written as 3 or 3.0.
    doc = Doc(client_id=1)
    map0 = doc.get("map", type=Map)
    map0["int"] = 3
    map0["whole"] = 14.0
    map0["half"] = 0.5
    map0["wide"] = 2**31
    update = doc.get_update()
    assert b"\x03int\x01\x7d\x03" in update
    assert b"\x05whole\x01\x7d\x0e" in update
    assert b"\x04half\x01\x7c" in update
    assert b"\x04wide\x01\x7c" in update
    remote = Doc()
    remote.apply_update(update)
    assert remote.get("map", type=Map).to_py() == {
        "int": 3.0,
        "whole": 14.0,
        "half": 0.5,
        "wide": 2147483648.0,
    }


@pytest.mark.parametrize(
    "value, tag, local_type, remote_type",
    [
        (3, 125, float, float),
        (-3, 125, float, float),
        (14.0, 125, float, float),
        (-14.0, 125, float, float),
        (0.5, 124, float, float),
        (-0.5, 124, float, float),
        (2**31 - 1, 125, float, float),
        (-(2**31 - 1), 125, float, float),
        (2**31, 124, float, float),
        (-(2**31), 124, float, float),
        (float(2**31 - 1), 125, float, float),
        (float(-(2**31)), 124, float, float),
        (2**53 - 1, 123, float, float),
        (-(2**53 - 1), 123, float, float),
        (2**53, 124, int, float),
        (-(2**53), 124, int, float),
        (2**53 + 1, 122, int, int),
        (-(2**53 + 1), 122, int, int),
        (float(2**53 - 1), 123, float, float),
        (float(-(2**53 - 1)), 123, float, float),
        (float(2**53), 124, float, float),
        (float(-(2**53)), 124, float, float),
    ],
)
def test_number_encoding_boundaries(value, tag, local_type, remote_type):
    doc = Doc(client_id=1)
    map0 = doc.get("map", type=Map)
    map0["value"] = value
    local = map0["value"]
    assert local == value
    assert type(local) is local_type

    update = doc.get_update()
    # The key is followed by a one-element Any payload and its lib0 type tag:
    # 125 integer, 124 float32, 123 float64, 122 bigint.
    assert b"\x05value\x01" + bytes([tag]) in update
    remote = Doc()
    remote.apply_update(update)
    result = remote.get("map", type=Map)["value"]
    assert result == value
    assert type(result) is remote_type


@pytest.mark.parametrize("value, tag", [(0.0, 125), (-0.0, 124)])
def test_signed_zero_roundtrip(value, tag):
    doc = Doc(client_id=1)
    map0 = doc.get("map", type=Map)
    map0["value"] = value
    update = doc.get_update()
    assert b"\x05value\x01" + bytes([tag]) in update
    remote = Doc()
    remote.apply_update(update)
    for map_ in (map0, remote.get("map", type=Map)):
        result = map_["value"]
        assert type(result) is float
        assert result == 0.0
        assert math.copysign(1.0, result) == math.copysign(1.0, value)


def test_fragment_conflict_invalid():
    with pytest.raises(ValueError, match="Cannot decode update"):
        has_fragment_conflict(b"\xff")


def test_fragment_conflict_requires_exactly_one_update():
    empty = Doc().get_update()
    with pytest.raises(ValueError, match="trailing bytes"):
        has_fragment_conflict(empty + empty)


def test_fragment_conflict_deletion_intervals():
    adjacent = bytes([0, 1, 1, 2, 0, 3, 3, 2])
    assert not has_fragment_conflict(adjacent)
    with pytest.raises(ValueError, match="overlapping"):
        has_fragment_conflict(bytes([0, 1, 1, 2, 0, 3, 2, 3]))
    with pytest.raises(ValueError, match="work limit"):
        has_fragment_conflict(adjacent, max_work=2)


def test_fragment_conflict_text_clocks_and_nested_values():
    doc = Doc(client_id=1)
    text = doc.get("text", type=Text)
    text += "A😀"
    values = doc.get("values", type=Map)
    values["nested"] = {"items": [True, None, 42, "payload"]}
    assert not has_fragment_conflict(doc.get_update())


def test_fragment_conflict_visits():
    doc = Doc(client_id=1)
    doc["map"] = Map({"a": XmlFragment(), "b": XmlFragment()})
    base = doc.get_update()
    for client in (2, 3, 2**53 - 1):
        peer = Doc(client_id=client)
        peer.apply_update(base)
        fragments = peer.get("map", type=Map)
        fragments["a"].children.append("x")
        fragments["b"].children.append("y")
        doc.apply_update(peer.get_update())

    update = doc.get_update()
    # Each fragment has two conflict visits. The threshold applies per fragment.
    assert has_fragment_conflict(update, limit=2)
    assert not has_fragment_conflict(update, limit=3)
    with pytest.raises(ValueError, match="positive"):
        has_fragment_conflict(update, limit=0)


def test_fragment_conflict_missing_dependency():
    doc = Doc(client_id=1)
    text = doc.get("text", type=Text)
    text += "abc"
    state = doc.get_state()
    text += "def"
    with pytest.raises(ValueError, match="resolvable snapshot dependencies"):
        has_fragment_conflict(doc.get_update(state))


def test_fragment_conflict_rejects_incomplete_snapshot():
    doc = Doc(client_id=1)
    doc["data"] = Map({"title": "🌱", "values": [True, None, 42]})
    update = doc.get_update()
    assert not has_fragment_conflict(update)
    for end in range(len(update)):
        with pytest.raises(ValueError):
            has_fragment_conflict(update[:end])


@pytest.mark.parametrize("depth", [64, 65])
def test_fragment_conflict_nested_value_limit(depth):
    value = None
    for _ in range(depth):
        value = [value]
    doc = Doc(client_id=1)
    doc["data"] = Map({"value": value})
    update = doc.get_update()
    if depth == 64:
        assert not has_fragment_conflict(update)
    else:
        with pytest.raises(ValueError, match="nesting limit"):
            has_fragment_conflict(update)
