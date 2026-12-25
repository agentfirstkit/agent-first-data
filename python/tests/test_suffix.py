"""Which names mark a value as sensitive, against the shared fixture."""

import json
from pathlib import Path

from agent_first_data import redacted_value
from agent_first_data.suffix import is_secret_name, is_url_name

FIXTURES = Path(__file__).resolve().parents[2] / "spec" / "fixtures"


def test_suffix_match_fixtures():
    for case in json.loads((FIXTURES / "suffix_match.json").read_text("utf-8")):
        name = case["name"]
        assert is_secret_name(name) == (case["suffix"] == "_secret"), name
        assert is_url_name(name) == (case["suffix"] == "_url"), name
        is_secret = redacted_value({name: "x"}) == {name: "***"}
        assert is_secret == (case["suffix"] == "_secret"), name
