from __future__ import annotations

from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]


def test_pyinstaller_spec_includes_transcript_runtime_modules():
    spec = (ROOT / "YT-DLP Media Tool.spec").read_text(encoding="utf-8")

    required_hiddenimports = [
        "transcript_worker",
        "core.transcripts",
        "core.transcripts.io",
        "core.transcripts.models",
        "core.transcripts.service",
        "core.transcripts.subtitle_parser",
        "core.transcripts.ytdlp_adapter",
    ]
    for module_name in required_hiddenimports:
        assert f"'{module_name}'" in spec


def test_phase14_does_not_add_transcript_runtime_dependencies():
    requirements = (ROOT / "requirements.txt").read_text(encoding="utf-8").splitlines()

    normalized = {
        line.strip().lower()
        for line in requirements
        if line.strip() and not line.strip().startswith("#")
    }
    assert normalized == {"yt-dlp>=2025.1.1", "pyqt6>=6.6"}
