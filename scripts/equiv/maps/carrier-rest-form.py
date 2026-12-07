"""Head map for the carrier refactor (array-types layer 1a): a head dump
spelled in the new carriers, rewritten to the base's spelling.

- `Sequence` holds `{slots, layout, form}`; an exact one (`layout: null`) is
  the base's bare slot list.
- `HashWithKeys` holds `{keys, rest, form}`; `rest: null` is `open: false`
  and a rest of (unknown, unknown) is `open: true`. A typed rest has no base
  spelling and is left as it is, so it shows as a change.
- `Composite::Hash` gained `form`, which the base has no word for.
"""

UNKNOWN_REST = {"key": "Unknown", "value": "Unknown"}


def rewrite(v):
    if isinstance(v, list):
        return [rewrite(x) for x in v]
    if not isinstance(v, dict):
        return v
    v = {k: rewrite(x) for k, x in v.items()}
    seq = v.get("Sequence")
    if len(v) == 1 and isinstance(seq, dict) and set(seq) == {"slots", "layout", "form"} and seq["layout"] is None:
        return {"Sequence": seq["slots"]}
    hwk = v.get("HashWithKeys")
    if len(v) == 1 and isinstance(hwk, dict) and set(hwk) == {"keys", "rest", "form"}:
        if hwk["rest"] is None or hwk["rest"] == UNKNOWN_REST:
            return {"HashWithKeys": {"keys": hwk["keys"], "open": hwk["rest"] is not None}}
    h = v.get("Hash")
    if len(v) == 1 and isinstance(h, dict) and set(h) == {"keys", "open", "form"}:
        return {"Hash": {"keys": h["keys"], "open": h["open"]}}
    return v
