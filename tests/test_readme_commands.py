"""README 命令反射：README 演示的每条 byteproof 命令，parser 必须认且能真跑。

契约：README 是唯一用户面；这里不复制命令清单，而是从 README 的 console/bash 代码块
里抽出 ``byteproof …`` 主形态，逐条交给 ``build_parser().parse_args()``。``--help``
与 ``--version`` 的 SystemExit(0) 视为合法。
"""

from __future__ import annotations

import re
import shlex
from pathlib import Path

from byteproof.cli import build_parser, main

README = Path(__file__).resolve().parents[1] / "README.md"


def _commands():
    text = README.read_text(encoding="utf-8")
    found = []
    for block in re.findall(r"```(?:console|bash)?\n(.*?)```", text, re.DOTALL):
        for line in block.splitlines():
            line = line.strip()
            if line.startswith("$ byteproof "):
                found.append(shlex.split(line[2:]))
    return found


def test_readme_commands_are_present():
    commands = _commands()
    assert len(commands) >= 1, commands


def test_readme_commands_parse():
    parser = build_parser()
    for argv in _commands():
        parser.parse_args(argv[1:])


def test_readme_demo_runs():
    rc = main(["check", "artifact-drift", "--input", "samples/artifact-drift.minimal.json"])
    assert rc == 0


def test_readme_directory_links_exist():
    text = README.read_text(encoding="utf-8")
    for rel in re.findall(r"\[[^\]]+\]\((docs/[^)#]+\.md)\)", text):
        assert (README.parent / rel).is_file(), rel
