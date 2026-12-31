#!/usr/bin/env python3
"""Unit tests for virtio-gpu-win GitHub helper bots (repo_bot.py & sync_labels.py)."""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPTS_DIR.parent.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import repo_bot  # noqa: E402
import sync_labels  # noqa: E402


class FakeClient:
    def __init__(self) -> None:
        self.repo = "799953468/virtio-gpu-win"
        self.added_labels: list[tuple[int, list[str]]] = []
        self.removed_labels: list[tuple[int, str]] = []
        self.comments: list[tuple[int, str]] = []
        self.reactions: list[tuple[int, str]] = []
        self.state_updates: list[tuple[int, str, str | None]] = []
        self.reviewers: list[tuple[int, list[str]]] = []
        self.pr_files: list[dict] = []
        self._labels_map = {
            "bug": "bug",
            "area/d3d12": "area/d3d12",
            "area/kmd": "area/kmd",
            "needs-more-info": "needs-more-info",
            "pinned": "pinned",
        }

    def get_repo_labels_map(self) -> dict[str, str]:
        return self._labels_map

    def list_pr_files(self, pr_number: int) -> list[dict]:
        return self.pr_files

    def add_labels(self, number: int, labels: list[str]) -> list[str]:
        self.added_labels.append((number, list(labels)))
        return labels

    def remove_label(self, number: int, label: str) -> None:
        self.removed_labels.append((number, label))

    def list_comments(self, number: int) -> list[dict]:
        return []

    def create_comment(self, number: int, body: str) -> dict:
        self.comments.append((number, body))
        return {"id": len(self.comments)}

    def upsert_marked_comment(self, number: int, marker: str, body: str) -> str:
        self.comments.append((number, f"{marker}\n{body}"))
        return "created"

    def add_comment_reaction(self, comment_id: int, reaction: str) -> None:
        self.reactions.append((comment_id, reaction))

    def update_issue_state(self, number: int, state: str, state_reason: str | None = None) -> None:
        self.state_updates.append((number, state, state_reason))

    def request_reviewers(self, pr_number: int, reviewers: list[str]) -> None:
        self.reviewers.append((pr_number, list(reviewers)))


class TestLabelsSync(unittest.TestCase):
    def test_labels_json_is_valid(self) -> None:
        specs = sync_labels.load_label_specs(REPO_ROOT / ".github" / "labels.json")
        names = {s.name for s in specs}
        for required in ("bug", "area/kmd", "area/d3d12", "area/d3d11", "area/rdp-dwm", "size/M"):
            self.assertIn(required, names)

    def test_sync_plan_create_update_delete(self) -> None:
        desired = [
            sync_labels.LabelSpec("bug", "d73a4a", "Bug"),
            sync_labels.LabelSpec("area/d3d12", "5319e7", "D3D12"),
        ]
        existing = [
            {"name": "bug", "color": "ffffff", "description": "Old"},
            {"name": "legacy", "color": "000000", "description": "Drop me"},
        ]
        plan = sync_labels.compute_sync_plan(desired, existing, prune=True)
        self.assertEqual([s.name for s in plan.to_create], ["area/d3d12"])
        self.assertEqual([n for n, _ in plan.to_update], ["bug"])
        self.assertEqual(plan.to_delete, ["legacy"])


class TestRepoBot(unittest.TestCase):
    def test_conventional_title_validation(self) -> None:
        ok, ty, sc = repo_bot.check_conventional_title("feat(d3d12): implement ExecuteIndirect")
        self.assertTrue(ok)
        self.assertEqual((ty, sc), ("feat", "d3d12"))
        bad, _, _ = repo_bot.check_conventional_title("Update files")
        self.assertFalse(bad)

    def test_pr_labels_and_size(self) -> None:
        files = [
            {"filename": "crates/viogpu3d-umd/src/d3d12_umd/cmdlist.rs", "additions": 80, "deletions": 10},
            {"filename": "crates/wddm-sys/src/d3d12_umd.rs", "additions": 40, "deletions": 0},
            {"filename": "dist/viogpu3d/viogpu3d.sys", "additions": 9999, "deletions": 0},
        ]
        labels, size, lines = repo_bot.infer_pr_labels("fix(d3d12): map GPU VA on E_PENDING", files)
        self.assertEqual(size, "size/M")
        self.assertEqual(lines, 130)
        self.assertIn("bug", labels)
        self.assertIn("area/d3d12", labels)
        self.assertIn("area/abi-packaging", labels)

    def test_issue_triage_detects_missing_diagnostics_and_zh(self) -> None:
        client = FakeClient()
        issue = {
            "number": 12,
            "title": "Win11 下 Edge 出现白屏",
            "body": "打开浏览器白屏了",
            "user": {"login": "tester", "type": "User"},
            "author_association": "NONE",
            "labels": [],
        }
        repo_bot.handle_issue_triage(client, issue, action="opened")
        added = client.added_labels[0][1]
        self.assertIn("bug", added)
        self.assertIn("area/d3d11", added)
        self.assertIn("area/rdp-dwm", added)
        self.assertIn("os/win11", added)
        self.assertIn("needs-more-info", added)
        self.assertIn("viogpu-ctl info", client.comments[0][1])

    def test_slash_commands_ignore_fences_and_execute_for_maintainer(self) -> None:
        cmds = repo_bot.parse_slash_commands("```\n/close\n```\n> /pin\n/label area/d3d12\n/duplicate #5")
        self.assertEqual([(c.name, c.args) for c in cmds], [("label", "area/d3d12"), ("duplicate", "#5")])

        client = FakeClient()
        event = {
            "comment": {
                "id": 99,
                "body": "/label area/d3d12\n/pin",
                "user": {"login": "799953468", "type": "User"},
                "author_association": "OWNER",
            },
            "issue": {
                "number": 7,
                "title": "D3D12 issue",
                "body": "Details",
                "user": {"login": "someone", "type": "User"},
                "labels": [],
            },
        }
        repo_bot.handle_issue_comment(client, event)
        self.assertEqual(client.reactions, [(99, "rocket")])
        flat_added = [lbl for _, batch in client.added_labels for lbl in batch]
        self.assertIn("area/d3d12", flat_added)
        self.assertIn("pinned", flat_added)

    def test_ci_status_injection_and_matching(self) -> None:
        ci_block = repo_bot.render_ci_status_block(
            lang="zh",
            repo="799953468/virtio-gpu-win",
            head_sha="abcdef1234567",
            conclusion="success",
            run_id=42,
            run_url="https://github.com/799953468/virtio-gpu-win/actions/runs/42",
            artifacts=[{"id": 55, "name": "virtio-gpu-win-abcdef1", "size_in_bytes": 1500000, "expired": False}],
        )
        summary = "Header\n\n<details>\n<summary>Cmds</summary>\n</details>"
        merged = repo_bot.inject_ci_status_block(summary, ci_block)
        self.assertIn("下载驱动包", merged)
        extracted = repo_bot.extract_matching_ci_status_block(merged, "abcdef1234567")
        self.assertIsNotNone(extracted)
        self.assertIsNone(repo_bot.extract_matching_ci_status_block(merged, "0000000"))


if __name__ == "__main__":
    unittest.main()
