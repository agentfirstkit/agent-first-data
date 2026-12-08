"""Validation against the frozen portable slug character data."""

import json
import re
from bisect import bisect_left
from functools import lru_cache
from pathlib import Path


@lru_cache(maxsize=1)
def _table():
    asset = Path(__file__).with_name("assets") / "slug-character-table-v1.json"
    ranges = json.loads(asset.read_text(encoding="utf-8"))["ranges"]
    return [row["last"] for row in ranges], ranges


_DEVICE = re.compile(r"con|prn|aux|nul|com[0-9]|lpt[0-9]", re.ASCII | re.IGNORECASE)


def is_valid_slug(value: str) -> bool:
    """Check the portable `_slug` path segment contract."""
    if not value or len(value) > 255 or value.startswith("-") or value.endswith("."):
        return False
    try:
        if len(value.encode("utf-8")) > 255:
            return False
    except UnicodeEncodeError:
        return False
    if _DEVICE.fullmatch(value.partition(".")[0]):
        return False
    ends, ranges = _table()
    attached = False
    for char in value:
        if char in "-_.@":
            attached = False
            continue
        scalar = ord(char)
        index = bisect_left(ends, scalar)
        if index == len(ranges) or ranges[index]["first"] > scalar:
            return False
        if ranges[index]["kind"] == "mark" and not attached:
            return False
        attached = True
    return True
