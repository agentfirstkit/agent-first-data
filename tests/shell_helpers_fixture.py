#!/usr/bin/env python3
"""Run spec/fixtures/shell_helpers.json identically across every installed shell.

Locks down behavioral parity between Bash (default + Bash 3.2), Zsh, and
PowerShell (`pwsh` / Windows `powershell`) so no helper can quietly drift in
exit status, stream routing, redaction, or argument resolution.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "spec" / "fixtures" / "shell_helpers.json"


def resolve_afdata_bin() -> str:
    env_bin = os.environ.get("AFDATA_BIN")
    if env_bin:
        return env_bin
    for name in ("afdata", "afdata.exe"):
        candidate = ROOT / "target" / "debug" / name
        if candidate.is_file():
            return str(candidate)
    raise SystemExit("Set AFDATA_BIN or build target/debug/afdata first")


def _working_bash(candidate: str | None) -> str | None:
    if not candidate:
        return None
    if os.name == "nt" and not os.path.isfile(candidate) and os.path.isfile(candidate + ".exe"):
        candidate += ".exe"
    if not os.path.isfile(candidate):
        return None
    res = subprocess.run(
        [candidate, "-c", 'printf "%s" "$BASH_VERSION"'],
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
    )
    return candidate if res.returncode == 0 and res.stdout.strip() else None


def detect_shells() -> list[tuple[str, str, list[str]]]:
    """Return `(label, family, command_prefix)` for every shell on this host."""
    shells: list[tuple[str, str, list[str]]] = []
    bash_candidates = [shutil.which("bash")]
    if os.name == "nt":
        bash_candidates.extend(
            [
                r"C:\Program Files\Git\bin\bash.exe",
                r"C:\Program Files\Git\usr\bin\bash.exe",
            ]
        )
    bash = next((b for c in bash_candidates if (b := _working_bash(c))), None)
    if bash:
        shells.append(("bash", "unix", [bash]))
        oldest = _working_bash(os.environ.get("OLDEST_BASH", "/bin/bash"))
        if oldest:
            v_default = subprocess.check_output([bash, "-c", 'echo "$BASH_VERSION"'], text=True).strip()
            v_oldest = subprocess.check_output([oldest, "-c", 'echo "$BASH_VERSION"'], text=True).strip()
            if v_oldest != v_default:
                shells.append(("bash32", "unix", [oldest]))
    zsh = shutil.which("zsh")
    if zsh:
        shells.append(("zsh", "unix", [zsh]))
    pwsh = shutil.which("pwsh")
    if pwsh:
        shells.append(("pwsh", "powershell", [pwsh, "-NoProfile", "-File"]))
    elif os.name == "nt":
        win_ps = shutil.which("powershell")
        if win_ps:
            shells.append(("powershell", "powershell", [win_ps, "-NoProfile", "-File"]))
    if not shells:
        raise SystemExit("No supported shells found on PATH")
    return shells


def build_script(label: str, family: str, body: str) -> str:
    if family == "unix":
        subcmd = "zsh" if label == "zsh" else "bash"
        return (
            "set -euo pipefail\n"
            f'_afdata_src="$("$AFDATA_BIN" shell {subcmd})"\n'
            'source /dev/stdin <<<"$_afdata_src"\n'
            "unset _afdata_src\n"
            f"{body}\n"
        )
    return (
        "$ErrorActionPreference = 'Stop'\n"
        ". ([scriptblock]::Create((& $env:AFDATA_BIN shell powershell | Out-String)))\n"
        f"{body}\n"
    )


def parse_jsonl(text: str, where: str) -> list[dict]:
    events: list[dict] = []
    for line in text.splitlines():
        if not line.strip():
            continue
        try:
            events.append(json.loads(line))
        except json.JSONDecodeError as exc:
            raise AssertionError(f"{where}: invalid JSON line {line!r}: {exc}") from exc
    return events


def run_case(
    afdata_bin: str,
    label: str,
    family: str,
    prefix: list[str],
    case: dict,
) -> None:
    name = f"{label}/{case['name']}"
    with tempfile.TemporaryDirectory(prefix="afdata-shell-fixture-") as tmp:
        workdir = Path(tmp)
        for rel, content in case.get("files", {}).items():
            target = workdir / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            with target.open("w", encoding="utf-8", newline="\n") as handle:
                handle.write(content)

        ext = ".ps1" if family == "powershell" else ".sh"
        script_path = workdir / f"_case{ext}"
        with script_path.open("w", encoding="utf-8", newline="\n") as handle:
            handle.write(build_script(label, family, case[family]))

        env = os.environ.copy()
        env["AFDATA_BIN"] = afdata_bin
        env.pop("AFDATA_OUTPUT", None)
        env.pop("AFDATA_OUTPUT_TO", None)
        for key, value in case.get("env", {}).items():
            env[key] = value

        argv = [str(a) for a in case.get("argv", [])]
        proc = subprocess.run(
            [*prefix, str(script_path), *argv],
            cwd=workdir,
            env=env,
            text=True,
            encoding="utf-8",
            capture_output=True,
            timeout=30,
            check=False,
        )

        expect = case["expect"]
        assert proc.returncode == expect["exit_code"], (
            f"{name}: expected exit {expect['exit_code']}, got {proc.returncode}\n"
            f"stdout={proc.stdout!r}\nstderr={proc.stderr!r}"
        )

        if expect.get("stdout_empty"):
            assert proc.stdout == "", f"{name}: expected empty stdout, got {proc.stdout!r}"
        if expect.get("stderr_empty"):
            assert proc.stderr == "", f"{name}: expected empty stderr, got {proc.stderr!r}"

        for needle in expect.get("stdout_contains", []):
            assert needle in proc.stdout, (
                f"{name}: expected {needle!r} in stdout, got {proc.stdout!r}"
            )
        for needle in expect.get("stderr_contains", []):
            assert needle in proc.stderr, (
                f"{name}: expected {needle!r} in stderr, got {proc.stderr!r}"
            )
        for canary in expect.get("no_leak", []):
            assert canary not in proc.stdout and canary not in proc.stderr, (
                f"{name}: secret canary {canary!r} leaked!\n"
                f"stdout={proc.stdout!r}\nstderr={proc.stderr!r}"
            )

        if "stdout_event_kinds" in expect:
            kinds = [e["kind"] for e in parse_jsonl(proc.stdout, f"{name} stdout")]
            assert kinds == expect["stdout_event_kinds"], (
                f"{name}: stdout event kinds {kinds!r} != {expect['stdout_event_kinds']!r}"
            )
        if "stderr_event_kinds" in expect:
            kinds = [e["kind"] for e in parse_jsonl(proc.stderr, f"{name} stderr")]
            assert kinds == expect["stderr_event_kinds"], (
                f"{name}: stderr event kinds {kinds!r} != {expect['stderr_event_kinds']!r}"
            )
        if expect.get("stdout_valid_stream"):
            val = subprocess.run(
                [afdata_bin, "validate", "-", "--contract", "event-stream", "--input-format", "jsonl"],
                input=proc.stdout,
                text=True,
                encoding="utf-8",
                capture_output=True,
                check=False,
            )
            assert val.returncode == 0, (
                f"{name}: stdout failed event-stream validation: {val.stderr!r}\nstdout={proc.stdout!r}"
            )

        if "error_code" in expect:
            route = case.get("env", {}).get("AFDATA_OUTPUT_TO", "split")
            err_stream = proc.stdout if route == "stdout" else proc.stderr
            events = parse_jsonl(err_stream, f"{name} error stream ({route})")
            assert len(events) == 1 and events[0].get("kind") == "error", (
                f"{name}: expected 1 error event on {route}, got {err_stream!r}"
            )
            code = events[0]["error"]["code"]
            assert code == expect["error_code"], (
                f"{name}: expected error.code={expect['error_code']!r}, got {code!r}"
            )

        for rel, expected_text in expect.get("files_after", {}).items():
            actual_text = (workdir / rel).read_text(encoding="utf-8").replace("\r\n", "\n")
            assert actual_text == expected_text, (
                f"{name}: file {rel} mismatch:\nactual={actual_text!r}\nexpected={expected_text!r}"
            )
        for rel in expect.get("files_absent", []):
            assert not (workdir / rel).exists(), f"{name}: file {rel} must not exist"


def main() -> int:
    afdata_bin = resolve_afdata_bin()
    data = json.loads(FIXTURE.read_text(encoding="utf-8"))
    cases = data["cases"]
    shells = detect_shells()
    total = 0
    for label, family, prefix in shells:
        for case in cases:
            run_case(afdata_bin, label, family, prefix, case)
            total += 1
    names = ", ".join(label for label, _, _ in shells)
    print(f"shell_helpers fixture ok: {len(cases)} cases x {len(shells)} shells ({names}) = {total} runs")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
