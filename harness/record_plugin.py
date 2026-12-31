"""pytest plugin: record every (subject) an organ's evaluate() is called with.

Driven by harness/gen_corpus.py. Environment:
    BP_CORPUS_DIR   directory to write <hash>.json subjects into
    BP_CORPUS_SLUG  organ slug to record
"""
from __future__ import annotations

import hashlib
import json
import os

_DIR = os.environ.get("BP_CORPUS_DIR", "")
_SLUG = os.environ.get("BP_CORPUS_SLUG", "")
_SEEN = set()


def _record(subject):
    if not _DIR or not isinstance(subject, dict):
        return
    try:
        key = hashlib.sha256(
            json.dumps(subject, sort_keys=True, ensure_ascii=False, default=str).encode("utf-8")
        ).hexdigest()[:16]
        if key in _SEEN:
            return
        _SEEN.add(key)
        path = os.path.join(_DIR, key + ".json")
        if not os.path.exists(path):
            with open(path, "w", encoding="utf-8", newline="\n") as fh:
                json.dump(subject, fh, ensure_ascii=False, indent=2, default=str)
                fh.write("\n")
    except Exception:
        pass


def _wrap(pack):
    original = pack.evaluate

    def wrapped(subject, basis):
        _record(subject)
        return original(subject, basis)

    try:
        object.__setattr__(pack, "evaluate", wrapped)
    except Exception:
        pass


def pytest_configure(config):
    if not _DIR or not _SLUG:
        return
    from byteproof.auditors import load_builtin

    load_builtin()
    from byteproof.core import registry as reg

    original_get = reg.get

    def get(slug):
        pack = original_get(slug)
        if slug == _SLUG:
            _wrap(pack)
        return pack

    reg.get = get
    module_name = _SLUG.replace("-", "_")
    for suffix in ("audit", "api"):
        try:
            module = __import__("byteproof.auditors.%s.%s" % (module_name, suffix), fromlist=["evaluate"])
            original = module.evaluate

            def make(original=original):
                def wrapped(subject, basis):
                    _record(subject)
                    return original(subject, basis)

                return wrapped

            module.evaluate = make()
        except Exception:
            pass
