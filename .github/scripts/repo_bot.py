#!/usr/bin/env python3
"""virtio-gpu-win Issue & Pull Request automation bot.

Designed for fork-safe GitHub Actions execution (pull_request_target / issues / issue_comment / workflow_run):
- Reads untrusted event data exclusively from GITHUB_EVENT_PATH JSON (never shell interpolation).
- Never checks out or executes untrusted PR code.
- Uses only Python standard library + GitHub REST API via GITHUB_TOKEN.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shlex
import sys
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

API_BASE = "https://api.github.com"
MAINTAINER_ASSOCIATIONS = frozenset({"OWNER", "MEMBER", "COLLABORATOR"})

ISSUE_TRIAGE_MARKER = "<!-- viogpu-bot:issue-triage -->"
PR_SUMMARY_MARKER = "<!-- viogpu-bot:pr-summary -->"
CI_STATUS_START = "<!-- viogpu-bot:ci-status:start -->"
CI_STATUS_END = "<!-- viogpu-bot:ci-status:end -->"

TYPE_LABELS = frozenset({"bug", "enhancement", "compat", "documentation", "question"})
SIZE_LABELS = ("size/XS", "size/S", "size/M", "size/L", "size/XL")

CONVENTIONAL_TITLE_RE = re.compile(
    r"^(?P<type>feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert)"
    r"(?:\((?P<scope>[a-z0-9][a-z0-9._/-]*)\))?"
    r"(?P<breaking>!)?: (?P<subject>.+)$"
)

CLOSING_ISSUE_RE = re.compile(
    r"\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s+#(?P<num>\d+)\b",
    re.IGNORECASE,
)
ANY_ISSUE_REF_RE = re.compile(r"(?<![A-Za-z0-9_])#(?P<num>\d+)\b")

EMPTY_FORM_VALUES = frozenset(
    {
        "",
        "_no response_",
        "no response",
        "none",
        "n/a",
        "na",
        "null",
        "-",
        "无",
        "暂无",
        "没有",
    }
)

AREA_KEYWORD_RULES: tuple[tuple[str, tuple[str, ...]], ...] = (
    (
        "area/kmd",
        (
            r"\bviogpu3d\.sys\b",
            r"\bkmd\b",
            r"\bbsod\b",
            r"\bbugcheck\b",
            r"\btdr\b",
            r"\bvideo_tdr_failure\b",
            r"\bdirql\b",
            r"\bvidpn\b",
            r"\bdxgkrnl\b",
            r"蓝屏",
            r"内核驱动",
            r"驱动重启",
        ),
    ),
    (
        "area/d3d12",
        (
            r"\bd3d12\b",
            r"\bdirectx\s*12\b",
            r"\bdx12\b",
            r"\bopenadapter12\b",
            r"\broot\s*signature\b",
            r"\bdescriptor\s*heap\b",
            r"\bcommand\s*list\b",
        ),
    ),
    (
        "area/d3d11",
        (
            r"\bd3d11\b",
            r"\bdirectx\s*11\b",
            r"\bdx11\b",
            r"\bopenadapter10_2\b",
            r"\bdxgi\b",
            r"\bmsaa\b",
            r"\bedge\b",
            r"\bchrome\b",
            r"\bchromium\b",
            r"\bdirect2d\b",
            r"\bd2d\b",
        ),
    ),
    (
        "area/d3d9",
        (
            r"\bd3d9\b",
            r"\bdirectx\s*9\b",
            r"\bdx9\b",
            r"\bwpf\b",
            r"\bopenadapter\b",
        ),
    ),
    (
        "area/shader-tgsi",
        (
            r"\bdxbc\b",
            r"\btgsi\b",
            r"\bhlsl\b",
            r"\bsm\s*5(?:\.1)?\b",
            r"\bshader\b",
            r"着色器",
        ),
    ),
    (
        "area/virgl-proto",
        (
            r"\bvirgl\b",
            r"\bvirglrenderer\b",
            r"\bvirtqueue\b",
            r"\bvirtio-gpu\b",
            r"\bviogpu-emu\b",
        ),
    ),
    (
        "area/vulkan-venus",
        (
            r"\bvulkan\b",
            r"\bvenus\b",
            r"\bicd\b",
            r"\bblob\b",
        ),
    ),
    (
        "area/rdp-dwm",
        (
            r"\brdp\b",
            r"\bmstsc\b",
            r"\bdwm\b",
            r"\bime\b",
            r"\bwarp\b",
            r"远程桌面",
            r"黑屏",
            r"白屏",
            r"输入法",
            r"花屏",
        ),
    ),
    (
        "area/abi-packaging",
        (
            r"\babi\b",
            r"\bwddm-sys\b",
            r"\bwow64\b",
            r"\binf2cat\b",
            r"\binfverif\b",
            r"\bviogpu3d\.inf\b",
            r"签名",
            r"安装包",
        ),
    ),
    (
        "area/ci-build",
        (
            r"\bgithub\s*actions\b",
            r"\bworkflow\b",
            r"\bci\b",
            r"编译失败",
            r"构建失败",
        ),
    ),
)

PR_PATH_RULES: tuple[tuple[re.Pattern[str], str], ...] = (
    (re.compile(r"^crates/viogpu3d-kmd/"), "area/kmd"),
    (re.compile(r"^crates/viogpu3d-umd/src/d3d12_umd(?:\.rs|/)"), "area/d3d12"),
    (re.compile(r"^crates/viogpu-ctl/src/d3d12_live\.rs$"), "area/d3d12"),
    (re.compile(r"^crates/viogpu3d-umd/src/d3d11_umd(?:\.rs|/)"), "area/d3d11"),
    (re.compile(r"^crates/viogpu3d-umd/src/(?:format_caps|kmt_mem|drv_slot|virgl_ctx)\.rs$"), "area/d3d11"),
    (re.compile(r"^crates/viogpu3d-umd/src/(?:d3d9_umd|dx9_to_tgsi)\.rs$"), "area/d3d9"),
    (re.compile(r"^crates/viogpu3d-umd/src/dxbc_to_tgsi\.rs$"), "area/shader-tgsi"),
    (re.compile(r"^crates/viogpu3d-umd/src/vulkan_icd\.rs$"), "area/vulkan-venus"),
    (re.compile(r"^crates/(?:virtio-gpu-proto|virtio-gpu-device|viogpu-emu)/"), "area/virgl-proto"),
    (re.compile(r"^crates/(?:wddm-sys|viogpu-abi)/|^tools/verify-wddm-abi/|^packaging/"), "area/abi-packaging"),
    (re.compile(r"^scripts/(?:rdp-guard|install-local-test)\.ps1$"), "area/rdp-dwm"),
    (re.compile(r"^\.github/|^scripts/"), "area/ci-build"),
    (re.compile(r"(?:^|/)README(?:[._-][A-Za-z-]+)?\.md$|^docs/|\.md$"), "documentation"),
)

SCOPE_TO_LABELS: dict[str, tuple[str, ...]] = {
    "kmd": ("area/kmd",),
    "ddi": ("area/kmd",),
    "d3d12": ("area/d3d12",),
    "dx12": ("area/d3d12",),
    "d3d11": ("area/d3d11",),
    "dx11": ("area/d3d11",),
    "dxgi": ("area/d3d11",),
    "d3d9": ("area/d3d9",),
    "shader": ("area/shader-tgsi",),
    "tgsi": ("area/shader-tgsi",),
    "dxbc": ("area/shader-tgsi",),
    "virgl": ("area/virgl-proto",),
    "emu": ("area/virgl-proto",),
    "vulkan": ("area/vulkan-venus",),
    "venus": ("area/vulkan-venus",),
    "rdp": ("area/rdp-dwm",),
    "dwm": ("area/rdp-dwm",),
    "ime": ("area/rdp-dwm",),
    "abi": ("area/abi-packaging",),
    "inf": ("area/abi-packaging",),
    "wow64": ("area/abi-packaging",),
    "ci": ("area/ci-build",),
    "bot": ("area/ci-build",),
    "release": ("area/ci-build",),
    "docs": ("documentation",),
}

OS_WIN11_RE = re.compile(r"(?:windows\s*11|\bwin11\b|\b226[23]\d\b|\b26[123]\d\d\b)", re.IGNORECASE)
OS_WIN10_RE = re.compile(r"(?:windows\s*10|\bwin10\b|\b1904[1-5]\b|server\s*20(?:19|22|25))", re.IGNORECASE)
HOST_LINUX_RE = re.compile(r"(?:qemu.*kvm|\bkvm\b|\blinux\b|\bubuntu\b|\bdebian\b|\barch\b|\bfedora\b|\bproxmox\b|\bpve\b|\bmesa\b)", re.IGNORECASE)
HOST_MACOS_RE = re.compile(r"(?:\bmacos\b|\butm\b|apple\s*silicon|\bm[1-4]\b|\bhvf\b)", re.IGNORECASE)

NON_COUNTED_SIZE_SUFFIXES = (
    ".png",
    ".jpg",
    ".jpeg",
    ".webp",
    ".gif",
    ".ico",
    ".sys",
    ".dll",
    ".exe",
    ".cat",
    ".zip",
    ".pdf",
    ".lock",
)


class BotApiError(RuntimeError):
    pass


class GitHubClient:
    def __init__(self, repo: str, token: str, api_base: str = API_BASE) -> None:
        self.repo = repo
        self.token = token
        self.api_base = api_base.rstrip("/")
        self._repo_labels_cache: dict[str, str] | None = None

    def request(
        self,
        method: str,
        path: str,
        payload: dict[str, Any] | list[Any] | None = None,
        *,
        allow_statuses: tuple[int, ...] = (),
    ) -> tuple[int, Any]:
        url = f"{self.api_base}{path}" if path.startswith("/") else path
        headers = {
            "Accept": "application/vnd.github+json",
            "Authorization": f"Bearer {self.token}",
            "X-GitHub-Api-Version": "2022-11-28",
            "User-Agent": "virtio-gpu-win-Repo-Bot",
        }
        data: bytes | None = None
        if payload is not None:
            data = json.dumps(payload).encode("utf-8")
            headers["Content-Type"] = "application/json"

        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=30) as resp:
                raw = resp.read().decode("utf-8").strip()
                return resp.status, (json.loads(raw) if raw else None)
        except urllib.error.HTTPError as exc:
            err_body = exc.read().decode("utf-8", errors="replace").strip()
            if exc.code in allow_statuses:
                try:
                    parsed = json.loads(err_body) if err_body else None
                except json.JSONDecodeError:
                    parsed = err_body
                return exc.code, parsed
            raise BotApiError(f"GitHub API {method} {path} failed ({exc.code}): {err_body}") from exc

    def get_repo_labels_map(self) -> dict[str, str]:
        if self._repo_labels_cache is not None:
            return self._repo_labels_cache
        mapping: dict[str, str] = {}
        page = 1
        while True:
            _, batch = self.request("GET", f"/repos/{self.repo}/labels?per_page=100&page={page}")
            if not batch:
                break
            for item in batch:
                name = str(item["name"])
                mapping[name.casefold()] = name
            if len(batch) < 100:
                break
            page += 1
        self._repo_labels_cache = mapping
        return mapping

    def get_issue(self, number: int) -> dict[str, Any]:
        _, data = self.request("GET", f"/repos/{self.repo}/issues/{number}")
        return data

    def get_pull(self, number: int) -> dict[str, Any]:
        _, data = self.request("GET", f"/repos/{self.repo}/pulls/{number}")
        return data

    def list_open_pulls(self, *, head: str | None = None) -> list[dict[str, Any]]:
        query = "state=open&per_page=100"
        if head:
            query += f"&head={urllib.parse.quote(head, safe=':')}"
        _, data = self.request("GET", f"/repos/{self.repo}/pulls?{query}")
        return list(data or [])

    def list_workflow_run_artifacts(self, run_id: int) -> list[dict[str, Any]]:
        _, data = self.request("GET", f"/repos/{self.repo}/actions/runs/{run_id}/artifacts?per_page=100")
        if isinstance(data, dict):
            return list(data.get("artifacts") or [])
        return []

    def list_pr_files(self, pr_number: int) -> list[dict[str, Any]]:
        files: list[dict[str, Any]] = []
        page = 1
        while True:
            _, batch = self.request("GET", f"/repos/{self.repo}/pulls/{pr_number}/files?per_page=100&page={page}")
            if not batch:
                break
            files.extend(batch)
            if len(batch) < 100:
                break
            page += 1
        return files

    def add_labels(self, number: int, labels: list[str]) -> list[str]:
        unique = [lbl for lbl in dict.fromkeys(labels) if lbl]
        if not unique:
            return []
        self.request("POST", f"/repos/{self.repo}/issues/{number}/labels", {"labels": unique})
        return unique

    def remove_label(self, number: int, label: str) -> None:
        encoded = urllib.parse.quote(label, safe="")
        self.request("DELETE", f"/repos/{self.repo}/issues/{number}/labels/{encoded}", allow_statuses=(404,))

    def list_comments(self, number: int) -> list[dict[str, Any]]:
        comments: list[dict[str, Any]] = []
        page = 1
        while True:
            _, batch = self.request("GET", f"/repos/{self.repo}/issues/{number}/comments?per_page=100&page={page}")
            if not batch:
                break
            comments.extend(batch)
            if len(batch) < 100:
                break
            page += 1
        return comments

    def create_comment(self, number: int, body: str) -> dict[str, Any]:
        _, data = self.request("POST", f"/repos/{self.repo}/issues/{number}/comments", {"body": body})
        return data

    def update_comment(self, comment_id: int, body: str) -> dict[str, Any]:
        _, data = self.request("PATCH", f"/repos/{self.repo}/issues/comments/{comment_id}", {"body": body})
        return data

    def upsert_marked_comment(self, number: int, marker: str, body: str) -> str:
        full_body = body if body.startswith(marker) else f"{marker}\n{body}"
        for comment in self.list_comments(number):
            existing_body = str(comment.get("body") or "")
            if marker in existing_body:
                if existing_body.strip() == full_body.strip():
                    return "unchanged"
                self.update_comment(int(comment["id"]), full_body)
                return "updated"
        self.create_comment(number, full_body)
        return "created"

    def add_comment_reaction(self, comment_id: int, reaction: str) -> None:
        self.request(
            "POST",
            f"/repos/{self.repo}/issues/comments/{comment_id}/reactions",
            {"content": reaction},
            allow_statuses=(404, 422),
        )

    def update_issue_state(self, number: int, state: str, state_reason: str | None = None) -> None:
        payload: dict[str, Any] = {"state": state}
        if state_reason:
            payload["state_reason"] = state_reason
        status, _ = self.request(
            "PATCH",
            f"/repos/{self.repo}/issues/{number}",
            payload,
            allow_statuses=(422,) if state_reason == "duplicate" else (),
        )
        if status == 422 and state_reason == "duplicate":
            self.request(
                "PATCH",
                f"/repos/{self.repo}/issues/{number}",
                {"state": state, "state_reason": "not_planned"},
            )

    def request_reviewers(self, pr_number: int, reviewers: list[str]) -> None:
        if not reviewers:
            return
        self.request(
            "POST",
            f"/repos/{self.repo}/pulls/{pr_number}/requested_reviewers",
            {"reviewers": reviewers},
            allow_statuses=(422,),
        )


def is_bot_user(user: dict[str, Any] | None) -> bool:
    if not user:
        return True
    login = str(user.get("login") or "")
    user_type = str(user.get("type") or "")
    return user_type == "Bot" or login.endswith("[bot]")


def is_maintainer(author_association: str | None) -> bool:
    return str(author_association or "").upper() in MAINTAINER_ASSOCIATIONS


def parse_issue_form(body: str) -> dict[str, str]:
    sections: dict[str, str] = {}
    if not body:
        return sections
    current_heading: str | None = None
    buf: list[str] = []

    def flush() -> None:
        if current_heading is not None:
            value = "\n".join(buf).strip()
            sections[current_heading] = "" if value.casefold() in EMPTY_FORM_VALUES else value

    for line in body.splitlines():
        m = re.match(r"^###\s+(.+?)\s*$", line)
        if m:
            flush()
            current_heading = m.group(1)
            buf = []
        elif current_heading is not None:
            buf.append(line)
    flush()
    return sections


def _strip_boilerplate(body: str) -> str:
    cleaned = re.sub(r"<!--.*?-->", " ", body or "", flags=re.DOTALL)
    cleaned = re.sub(r"```.*?```", " ", cleaned, flags=re.DOTALL)
    cleaned = re.sub(r"https?://\S+", " ", cleaned)
    lines: list[str] = []
    for line in cleaned.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#") or re.match(r"^- \[[ xX]\] ", stripped):
            continue
        if stripped.casefold() in EMPTY_FORM_VALUES:
            continue
        lines.append(stripped)
    return "\n".join(lines)


def detect_language(title: str, body: str) -> str:
    sample = f"{title or ''}\n{_strip_boilerplate(body or '')}"
    return "zh" if len(re.findall(r"[\u4e00-\u9fff]", sample)) >= 2 else "en"


def infer_issue_type(title: str, body: str, existing_labels: set[str]) -> str | None:
    if existing_labels & TYPE_LABELS:
        return None
    low = (title or "").strip().lower()
    if re.match(r"^(?:fix|bug)(?:\([^)]+\))?!?:", low) or low.startswith("[bug]"):
        return "bug"
    if re.match(r"^(?:feat|feature)(?:\([^)]+\))?!?:", low) or low.startswith(("[feat]", "[feature]")):
        return "enhancement"
    if re.match(r"^docs?(?:\([^)]+\))?!?:", low) or low.startswith("[doc"):
        return "documentation"
    if re.match(r"^compat(?:\([^)]+\))?!?:", low) or low.startswith("[compat]"):
        return "compat"

    combined = f"{title or ''}\n{_strip_boilerplate(body or '')}"
    if re.search(r"(?:bsod|bugcheck|tdr|crash|black\s*screen|white\s*screen|freeze|fail|error|broken|蓝屏|黑屏|白屏|花屏|闪退|卡死|报错|失败|异常)", combined, re.IGNORECASE):
        return "bug"
    if re.search(r"(?:feature\s*request|enhancement|support\s+for|proposal|功能建议|希望支持|新增)", combined, re.IGNORECASE):
        return "enhancement"
    if re.search(r"(?:how\s+to|question|请问|如何|怎么用)", combined, re.IGNORECASE):
        return "question"
    return None


def infer_issue_areas(title: str, body: str) -> list[str]:
    found: list[str] = []
    title_match = CONVENTIONAL_TITLE_RE.match((title or "").strip())
    if title_match and title_match.group("scope"):
        for lbl in SCOPE_TO_LABELS.get(title_match.group("scope").lower(), ()):
            if lbl.startswith("area/") and lbl not in found:
                found.append(lbl)

    text = f"{title or ''}\n{body or ''}"
    for label, patterns in AREA_KEYWORD_RULES:
        if label in found:
            continue
        if any(re.search(pat, text, re.IGNORECASE) for pat in patterns):
            found.append(label)
    return found[:3]


def infer_issue_env_labels(title: str, body: str) -> list[str]:
    text = f"{title or ''}\n{body or ''}"
    labels: list[str] = []
    if OS_WIN11_RE.search(text):
        labels.append("os/win11")
    elif OS_WIN10_RE.search(text):
        labels.append("os/win10")
    if HOST_MACOS_RE.search(text):
        labels.append("host/qemu-macos")
    elif HOST_LINUX_RE.search(text):
        labels.append("host/qemu-linux")
    return labels


@dataclass
class BugCompletenessResult:
    applicable: bool
    missing: list[str] = field(default_factory=list)


def _body_has_diagnostic_evidence(body: str) -> bool:
    code_blocks = re.findall(r"```[^\n]*\n(.*?)```", body or "", flags=re.DOTALL)
    if any(len(b.strip()) >= 20 for b in code_blocks):
        return True
    return bool(
        re.search(
            r"(?:viogpu-ctl|DiagStage|DiagInitErr|DiagCaps|VIRGL|OpenAdapter|0x[0-9a-fA-F]{6,}|"
            r"github\.com/user-attachments|!\[[^\]]*\]\([^)]+\)|minidump|MEMORY\.DMP|WinDbg|virglrenderer)",
            body or "",
            re.IGNORECASE,
        )
    )


def evaluate_bug_completeness(
    title: str,
    body: str,
    effective_labels: set[str],
    author_association: str | None,
) -> BugCompletenessResult:
    if "bug" not in effective_labels or is_maintainer(author_association):
        return BugCompletenessResult(applicable=False)

    combined = f"{title or ''}\n{body or ''}"
    missing: list[str] = []
    compact_len = len(re.sub(r"\s+", "", _strip_boilerplate(body or "")))
    if compact_len < 15:
        missing.append("description")
    has_guest_or_host = bool(
        OS_WIN11_RE.search(combined)
        or OS_WIN10_RE.search(combined)
        or re.search(r"(?:qemu|virglrenderer|virtio-vga|driverver|v\d+\.\d+)", combined, re.IGNORECASE)
    )
    if not has_guest_or_host:
        missing.append("env")
    if not _body_has_diagnostic_evidence(body or ""):
        missing.append("logs")
    return BugCompletenessResult(applicable=True, missing=missing)


def render_issue_triage_comment(
    *,
    lang: str,
    author: str,
    added_labels: list[str],
    completeness: BugCompletenessResult,
) -> str:
    label_badges = ", ".join(f"`{lbl}`" for lbl in added_labels) if added_labels else None
    if lang == "zh":
        lines = [f"👋 你好 @{author}，感谢反馈！`virtio-gpu-win` 自动分诊机器人已完成初步检查：", ""]
        if label_badges:
            lines.append(f"- **已自动添加标签**：{label_badges}")
        if completeness.applicable:
            if completeness.missing:
                lines.append("- **信息完整性**：⚠️ 缺少以下关键诊断信息，已暂时标记 `needs-more-info`：")
                if "env" in completeness.missing:
                    lines.append("  - **运行环境**：Windows 版本/Build、驱动版本、QEMU 与 `virglrenderer` 版本及启动参数")
                if "description" in completeness.missing:
                    lines.append("  - **复现步骤**：更具体的异常现象与复现操作")
                if "logs" in completeness.missing:
                    lines.append(
                        "  - **诊断日志**：请贴出 `viogpu-ctl info` / `test-d3d11` / `test-d3d12` 输出、"
                        "注册表 `DiagStage`/`DiagInitErr` 值或 WinDbg/截屏证据"
                    )
                lines.append("")
                lines.append("> 编辑主楼或回复补充信息后，机器人会自动移除 `needs-more-info` 标签。")
            else:
                lines.append("- **信息完整性**：✅ 环境与诊断信息已提供，等待维护者排查。")
        else:
            lines.append("- **下一步**：维护者会尽快查看，如有补充信息欢迎直接回复本 Issue。")
        return "\n".join(lines)

    lines = [f"👋 Hi @{author}, thanks for opening this issue! The `virtio-gpu-win` triage bot ran an initial check:", ""]
    if label_badges:
        lines.append(f"- **Auto-applied labels**: {label_badges}")
    if completeness.applicable:
        if completeness.missing:
            lines.append("- **Report completeness**: ⚠️ Missing key diagnostics — temporarily labeled `needs-more-info`:")
            if "env" in completeness.missing:
                lines.append("  - **Environment**: Windows guest build, driver version, QEMU & `virglrenderer` version/flags")
            if "description" in completeness.missing:
                lines.append("  - **Reproduction**: clearer description and steps to reproduce")
            if "logs" in completeness.missing:
                lines.append(
                    "  - **Diagnostics**: output from `viogpu-ctl info` / `test-d3d11` / `test-d3d12`, "
                    "`DiagStage`/`DiagInitErr` registry values, WinDbg output, or screenshots"
                )
            lines.append("")
            lines.append("> Edit the issue or reply with the missing details and the bot will remove `needs-more-info` automatically.")
        else:
            lines.append("- **Report completeness**: ✅ Environment details and diagnostics look present.")
    else:
        lines.append("- **Next steps**: A maintainer will review this soon.")
    return "\n".join(lines)


def check_conventional_title(title: str) -> tuple[bool, str | None, str | None]:
    m = CONVENTIONAL_TITLE_RE.match((title or "").strip())
    if not m:
        return False, None, None
    if len(m.group("subject").strip()) < 3:
        return False, None, None
    return True, m.group("type"), m.group("scope")


def compute_pr_size_label(files: list[dict[str, Any]]) -> tuple[str, int]:
    total = 0
    for f in files:
        filename = str(f.get("filename") or "").lower()
        if filename.endswith(NON_COUNTED_SIZE_SUFFIXES):
            continue
        total += int(f.get("additions") or 0) + int(f.get("deletions") or 0)
    if total < 20:
        return "size/XS", total
    if total < 100:
        return "size/S", total
    if total < 400:
        return "size/M", total
    if total < 1000:
        return "size/L", total
    return "size/XL", total


def infer_pr_labels(title: str, files: list[dict[str, Any]]) -> tuple[list[str], str, int]:
    labels: list[str] = []

    def add(lbl: str) -> None:
        if lbl not in labels:
            labels.append(lbl)

    valid_title, cc_type, cc_scope = check_conventional_title(title)
    if valid_title:
        if cc_type == "feat":
            add("enhancement")
        elif cc_type == "fix":
            add("bug")
        elif cc_type == "docs":
            add("documentation")
        elif cc_type in {"ci", "build"}:
            add("area/ci-build")
        if cc_scope:
            for lbl in SCOPE_TO_LABELS.get(cc_scope.lower(), ()):
                add(lbl)

    for f in files:
        filename = str(f.get("filename") or "")
        for pattern, label in PR_PATH_RULES:
            if pattern.search(filename):
                add(label)

    size_label, changed_lines = compute_pr_size_label(files)
    add(size_label)
    return labels, size_label, changed_lines


def extract_linked_issues(pr_number: int, title: str, body: str) -> tuple[list[int], list[int]]:
    combined = f"{title or ''}\n{body or ''}"
    closing = sorted({int(m.group("num")) for m in CLOSING_ISSUE_RE.finditer(combined) if int(m.group("num")) != pr_number})
    mentioned = sorted({int(m.group("num")) for m in ANY_ISSUE_REF_RE.finditer(combined) if int(m.group("num")) != pr_number})
    return closing, mentioned


def render_pr_summary_comment(
    *,
    lang: str,
    author: str,
    pr_number: int,
    draft: bool,
    title_valid: bool,
    size_label: str,
    changed_lines: int,
    file_count: int,
    area_labels: list[str],
    closing_issues: list[int],
    mentioned_issues: list[int],
    files: list[dict[str, Any]],
) -> str:
    filenames = [str(f.get("filename") or "") for f in files]
    touched_abi = any(f.startswith(("crates/wddm-sys/", "crates/viogpu-abi/")) for f in filenames)
    touched_kmd = any(f.startswith("crates/viogpu3d-kmd/") for f in filenames)
    touched_umd = any(f.startswith("crates/viogpu3d-umd/src/") for f in filenames)
    touched_tests = any("test" in f.lower() for f in filenames)
    touched_inf = any(f.startswith("packaging/") for f in filenames)

    issue_refs = closing_issues or mentioned_issues
    issue_str = ", ".join(f"#{n}" for n in issue_refs) if issue_refs else None
    areas_str = ", ".join(f"`{a}`" for a in area_labels) if area_labels else None

    if lang == "zh":
        title_cell = (
            "✅ 符合 Conventional Commits"
            if title_valid
            else "⚠️ 建议修改为 `type(scope): summary`（如 `fix(d3d12): ...` / `feat(kmd): ...`）"
        )
        linked_cell = (
            f"✅ {issue_str}"
            if closing_issues
            else (f"ℹ️ 提及 {issue_str}（如需合并后自动关闭请使用 `Fixes #N`）" if mentioned_issues else "ℹ️ 未关联 Issue")
        )
        draft_note = "（当前为 **Draft** 草稿）" if draft else ""
        lines = [
            f"👋 感谢 @{author} 提交 PR #{pr_number}！{draft_note}",
            "",
            "| 检查项 | 结果 |",
            "|---|---|",
            f"| **标题规范** | {title_cell} |",
            f"| **变更规模** | `{size_label}`（{file_count} 个文件，约 {changed_lines} 行变更） |",
            f"| **涉及模块** | {areas_str or '—'} |",
            f"| **关联 Issue** | {linked_cell} |",
        ]
        hints: list[str] = []
        if touched_abi:
            hints.append("检测到 `wddm-sys` / `viogpu-abi` 变更，请确认 `scripts/verify-abi.ps1`（x64 + x86 WoW64）全部通过。")
        if touched_kmd:
            hints.append("检测到 Ring 0 KMD 变更，请注意 `no_std`、IRQL 安全、栈大小（无 `__chkstk`）及自旋锁持锁时间。")
        if touched_umd and not touched_tests:
            hints.append("修改了 UMD 核心代码但未见测试文件更新，建议确认 `cargo test --workspace` 并按需补回归测试。")
        if touched_inf:
            hints.append("检测到 `packaging/` 变更，请确认 `InfVerif (/v /w)` 与 `Inf2Cat`（含 UTC `DriverVer` 检查）通过。")
        if hints:
            lines.append("")
            lines.append("**审查提醒**：")
            lines.extend(f"- {h}" for h in hints)
        lines.extend(
            [
                "",
                "<details>",
                "<summary>维护者快捷指令 / Maintainer Commands</summary>",
                "",
                "`/triage` · `/label <name>` · `/unlabel <name>` · `/needs-info [reason]` · `/duplicate #N` · `/close [reason]` · `/reopen` · `/pin` · `/help`",
                "</details>",
            ]
        )
        return "\n".join(lines)

    title_cell = (
        "✅ Matches Conventional Commits"
        if title_valid
        else "⚠️ Please use `type(scope): summary` (e.g. `fix(d3d12): ...` / `feat(kmd): ...`)"
    )
    linked_cell = (
        f"✅ {issue_str}"
        if closing_issues
        else (f"ℹ️ Mentions {issue_str} (use `Fixes #N` to auto-close on merge)" if mentioned_issues else "ℹ️ No linked issue")
    )
    draft_note = " (currently **Draft**)" if draft else ""
    lines = [
        f"👋 Thanks @{author} for opening PR #{pr_number}!{draft_note}",
        "",
        "| Check | Status |",
        "|---|---|",
        f"| **Title format** | {title_cell} |",
        f"| **Change size** | `{size_label}` ({file_count} files, ~{changed_lines} lines changed) |",
        f"| **Areas** | {areas_str or '—'} |",
        f"| **Linked issue** | {linked_cell} |",
    ]
    hints = []
    if touched_abi:
        hints.append("Detected `wddm-sys`/`viogpu-abi` changes — verify `scripts/verify-abi.ps1` passes for both x64 and x86 WoW64.")
    if touched_kmd:
        hints.append("Detected Ring 0 KMD changes — verify `no_std`, IRQL discipline, kernel stack usage, and spinlock hold time.")
    if touched_umd and not touched_tests:
        hints.append("UMD source changed without test updates — please verify `cargo test --workspace` and add regressions where applicable.")
    if touched_inf:
        hints.append("Detected `packaging/` changes — verify `InfVerif (/v /w)` and `Inf2Cat` pass.")
    if hints:
        lines.append("")
        lines.append("**Review notes**:")
        lines.extend(f"- {h}" for h in hints)
    lines.extend(
        [
            "",
            "<details>",
            "<summary>Maintainer Commands</summary>",
            "",
            "`/triage` · `/label <name>` · `/unlabel <name>` · `/needs-info [reason]` · `/duplicate #N` · `/close [reason]` · `/reopen` · `/pin` · `/help`",
            "</details>",
        ]
    )
    return "\n".join(lines)


@dataclass(frozen=True)
class SlashCommand:
    name: str
    args: str


SUPPORTED_COMMANDS = frozenset(
    {
        "needs-info",
        "need-info",
        "more-info",
        "duplicate",
        "dup",
        "wontfix",
        "invalid",
        "close",
        "reopen",
        "label",
        "unlabel",
        "remove-label",
        "pin",
        "unpin",
        "triage",
        "help",
        "bot-help",
    }
)


def parse_slash_commands(body: str) -> list[SlashCommand]:
    if not body:
        return []
    commands: list[SlashCommand] = []
    in_fence = False
    for raw_line in body.splitlines():
        stripped = raw_line.strip()
        if stripped.startswith("```"):
            in_fence = not in_fence
            continue
        if in_fence or not stripped or stripped.startswith(">"):
            continue
        m = re.match(r"^/([a-zA-Z][a-zA-Z0-9_-]*)(?:\s+(.*))?$", stripped)
        if not m:
            continue
        cmd = m.group(1).lower()
        if cmd in SUPPORTED_COMMANDS:
            commands.append(SlashCommand(name=cmd, args=(m.group(2) or "").strip()))
    return commands


def parse_label_args(raw_args: str) -> list[str]:
    if not raw_args:
        return []
    try:
        tokens = shlex.split(raw_args)
    except ValueError:
        tokens = raw_args.split()
    labels: list[str] = []
    for tok in tokens:
        for part in tok.split(","):
            cleaned = part.strip()
            if cleaned and cleaned not in labels:
                labels.append(cleaned)
    return labels


def format_bytes(num_bytes: int) -> str:
    size = max(0, int(num_bytes))
    if size >= 1024 * 1024:
        return f"{size / (1024 * 1024):.1f} MB"
    if size >= 1024:
        return f"{size / 1024:.1f} KB"
    return f"{size} B"


def render_ci_status_block(
    *,
    lang: str,
    repo: str,
    head_sha: str,
    conclusion: str,
    run_id: int,
    run_url: str,
    artifacts: list[dict[str, Any]],
) -> str:
    short_sha = (head_sha or "")[:7]
    active = [a for a in artifacts if not a.get("expired")]
    pkg = next((a for a in active if str(a.get("name") or "").startswith("virtio-gpu-win-")), None)

    if conclusion == "success":
        if pkg:
            pkg_name = str(pkg["name"])
            pkg_size = format_bytes(int(pkg.get("size_in_bytes") or 0))
            pkg_url = f"https://github.com/{repo}/actions/runs/{run_id}/artifacts/{pkg['id']}"
            line = (
                f"**CI 构建与驱动测试包**（`{short_sha}`）：✅ 通过 · "
                f"📦 [下载驱动包 (`{pkg_name}`, {pkg_size})]({pkg_url}) · [查看构建日志]({run_url})"
                if lang == "zh"
                else f"**CI & Driver Bundle** (`{short_sha}`): ✅ Passed · "
                f"📦 [Download driver package (`{pkg_name}`, {pkg_size})]({pkg_url}) · [View run]({run_url})"
            )
        else:
            line = (
                f"**CI 构建与 ABI 校验**（`{short_sha}`）：✅ 通过 · [查看构建日志]({run_url})"
                if lang == "zh"
                else f"**CI & ABI Verification** (`{short_sha}`): ✅ Passed · [View run]({run_url})"
            )
    elif conclusion in {"failure", "timed_out", "action_required"}:
        line = (
            f"**CI 构建与 ABI 校验**（`{short_sha}`）：❌ 失败（`{conclusion}`）· [查看失败日志]({run_url})"
            if lang == "zh"
            else f"**CI & ABI Verification** (`{short_sha}`): ❌ Failed (`{conclusion}`) · [View failure logs]({run_url})"
        )
    else:
        line = (
            f"**CI 构建与 ABI 校验**（`{short_sha}`）：ℹ️ 状态 `{conclusion}` · [查看构建日志]({run_url})"
            if lang == "zh"
            else f"**CI & ABI Verification** (`{short_sha}`): ℹ️ Status `{conclusion}` · [View run]({run_url})"
        )

    return "\n".join([CI_STATUS_START, f"<!-- viogpu-bot:ci-sha:{head_sha} -->", line, CI_STATUS_END])


def extract_matching_ci_status_block(comment_body: str, expected_head_sha: str) -> str | None:
    if not expected_head_sha:
        return None
    m = re.search(rf"{re.escape(CI_STATUS_START)}.*?{re.escape(CI_STATUS_END)}", comment_body or "", flags=re.DOTALL)
    if not m:
        return None
    block = m.group(0)
    return block if f"<!-- viogpu-bot:ci-sha:{expected_head_sha} -->" in block else None


def inject_ci_status_block(summary_body: str, ci_block: str) -> str:
    pattern = re.compile(rf"{re.escape(CI_STATUS_START)}.*?{re.escape(CI_STATUS_END)}", flags=re.DOTALL)
    if pattern.search(summary_body):
        return pattern.sub(lambda _: ci_block, summary_body, count=1)
    if "\n<details>" in summary_body:
        return summary_body.replace("\n<details>", f"\n\n{ci_block}\n\n<details>", 1)
    return f"{summary_body.rstrip()}\n\n{ci_block}"


def resolve_prs_for_workflow_run(client: GitHubClient, workflow_run: dict[str, Any]) -> list[dict[str, Any]]:
    head_sha = str(workflow_run.get("head_sha") or "")
    resolved: list[dict[str, Any]] = []
    seen: set[int] = set()
    for ref in workflow_run.get("pull_requests") or []:
        num = int(ref["number"])
        if num in seen:
            continue
        pr_obj = client.get_pull(num)
        if str(pr_obj.get("state") or "") == "open" and (
            not head_sha or str((pr_obj.get("head") or {}).get("sha") or "") == head_sha
        ):
            resolved.append(pr_obj)
            seen.add(num)
    if resolved or not head_sha:
        return resolved

    head_branch = str(workflow_run.get("head_branch") or "")
    head_owner = str(((workflow_run.get("head_repository") or {}).get("owner") or {}).get("login") or "")
    candidates = client.list_open_pulls(head=f"{head_owner}:{head_branch}") if (head_owner and head_branch) else []
    if not candidates:
        candidates = client.list_open_pulls()
    for pr_obj in candidates:
        num = int(pr_obj["number"])
        if num not in seen and str((pr_obj.get("head") or {}).get("sha") or "") == head_sha:
            resolved.append(pr_obj)
            seen.add(num)
    return resolved


def handle_issue_triage(
    client: GitHubClient,
    issue: dict[str, Any],
    *,
    action: str,
    force_comment: bool = False,
) -> None:
    if is_bot_user(issue.get("user")):
        return
    number = int(issue["number"])
    title = str(issue.get("title") or "")
    body = str(issue.get("body") or "")
    author = str(issue["user"]["login"])
    author_assoc = str(issue.get("author_association") or "")
    existing_labels = {str(lbl["name"]) for lbl in (issue.get("labels") or [])}

    labels_to_add: list[str] = []
    inferred_type = infer_issue_type(title, body, existing_labels)
    if inferred_type and inferred_type not in existing_labels:
        labels_to_add.append(inferred_type)
    for lbl in infer_issue_areas(title, body) + infer_issue_env_labels(title, body):
        if lbl not in existing_labels and lbl not in labels_to_add:
            labels_to_add.append(lbl)
    if action == "opened" and not is_maintainer(author_assoc) and "needs-triage" not in existing_labels:
        labels_to_add.append("needs-triage")

    effective = existing_labels | set(labels_to_add)
    completeness = evaluate_bug_completeness(title, body, effective, author_assoc)
    if completeness.applicable and completeness.missing:
        if "needs-more-info" not in existing_labels and "needs-more-info" not in labels_to_add:
            labels_to_add.append("needs-more-info")
    elif completeness.applicable and not completeness.missing and "needs-more-info" in existing_labels:
        client.remove_label(number, "needs-more-info")

    if labels_to_add:
        client.add_labels(number, labels_to_add)

    if action in {"opened", "reopened"} or force_comment or (action == "edited" and completeness.applicable):
        lang = detect_language(title, body)
        comment = render_issue_triage_comment(
            lang=lang,
            author=author,
            added_labels=[lbl for lbl in labels_to_add if lbl != "needs-triage"],
            completeness=completeness,
        )
        client.upsert_marked_comment(number, ISSUE_TRIAGE_MARKER, comment)


def handle_pr_triage(
    client: GitHubClient,
    pr: dict[str, Any],
    *,
    action: str,
    ci_status_block: str | None = None,
) -> None:
    if is_bot_user(pr.get("user")):
        return
    number = int(pr["number"])
    title = str(pr.get("title") or "")
    body = str(pr.get("body") or "")
    author = str(pr["user"]["login"])
    draft = bool(pr.get("draft"))
    head_sha = str((pr.get("head") or {}).get("sha") or "")
    existing_labels = {str(lbl["name"]) for lbl in (pr.get("labels") or [])}

    files = client.list_pr_files(number)
    inferred_labels, size_label, changed_lines = infer_pr_labels(title, files)

    for stale_size in SIZE_LABELS:
        if stale_size != size_label and stale_size in existing_labels:
            client.remove_label(number, stale_size)

    to_add = [lbl for lbl in inferred_labels if lbl not in existing_labels]
    if to_add:
        client.add_labels(number, to_add)

    repo_owner = client.repo.split("/", 1)[0]
    requested = {str(u.get("login") or "").casefold() for u in (pr.get("requested_reviewers") or [])}
    if (
        action in {"opened", "ready_for_review"}
        and not draft
        and author.casefold() != repo_owner.casefold()
        and repo_owner.casefold() not in requested
    ):
        client.request_reviewers(number, [repo_owner])

    title_valid, _, _ = check_conventional_title(title)
    closing_issues, mentioned_issues = extract_linked_issues(number, title, body)
    area_labels = sorted(lbl for lbl in (existing_labels | set(inferred_labels)) if lbl.startswith("area/"))
    lang = detect_language(title, body)
    summary = render_pr_summary_comment(
        lang=lang,
        author=author,
        pr_number=number,
        draft=draft,
        title_valid=title_valid,
        size_label=size_label,
        changed_lines=changed_lines,
        file_count=len(files),
        area_labels=area_labels,
        closing_issues=closing_issues,
        mentioned_issues=mentioned_issues,
        files=files,
    )

    effective_ci = ci_status_block
    if effective_ci is None and head_sha:
        for comment in client.list_comments(number):
            existing_body = str(comment.get("body") or "")
            if PR_SUMMARY_MARKER in existing_body:
                effective_ci = extract_matching_ci_status_block(existing_body, head_sha)
                break
    if effective_ci:
        summary = inject_ci_status_block(summary, effective_ci)

    client.upsert_marked_comment(number, PR_SUMMARY_MARKER, summary)


def handle_workflow_run(client: GitHubClient, event: dict[str, Any]) -> None:
    if str(event.get("action") or "") != "completed":
        return
    workflow_run = event.get("workflow_run") or {}
    if str(workflow_run.get("event") or "") != "pull_request":
        return
    conclusion = str(workflow_run.get("conclusion") or "")
    if conclusion in {"", "cancelled", "skipped", "neutral"}:
        return

    run_id = int(workflow_run["id"])
    run_url = str(workflow_run.get("html_url") or f"https://github.com/{client.repo}/actions/runs/{run_id}")
    head_sha = str(workflow_run.get("head_sha") or "")
    prs = resolve_prs_for_workflow_run(client, workflow_run)
    if not prs:
        return

    artifacts = client.list_workflow_run_artifacts(run_id)
    for pr_obj in prs:
        if is_bot_user(pr_obj.get("user")):
            continue
        number = int(pr_obj["number"])
        lang = detect_language(str(pr_obj.get("title") or ""), str(pr_obj.get("body") or ""))
        ci_block = render_ci_status_block(
            lang=lang,
            repo=client.repo,
            head_sha=head_sha,
            conclusion=conclusion,
            run_id=run_id,
            run_url=run_url,
            artifacts=artifacts,
        )
        existing_comment = next(
            (c for c in client.list_comments(number) if PR_SUMMARY_MARKER in str(c.get("body") or "")),
            None,
        )
        if existing_comment is not None:
            updated = inject_ci_status_block(str(existing_comment.get("body") or ""), ci_block)
            if updated.strip() != str(existing_comment.get("body") or "").strip():
                client.update_comment(int(existing_comment["id"]), updated)
        else:
            handle_pr_triage(client, pr_obj, action="synchronize", ci_status_block=ci_block)


def handle_issue_comment(client: GitHubClient, event: dict[str, Any]) -> None:
    comment = event.get("comment") or {}
    issue = event.get("issue") or {}
    if is_bot_user(comment.get("user")):
        return

    number = int(issue["number"])
    comment_id = int(comment["id"])
    comment_body = str(comment.get("body") or "")
    comment_author = str(comment["user"]["login"])
    comment_assoc = str(comment.get("author_association") or "")
    issue_author = str((issue.get("user") or {}).get("login") or "")
    existing_labels = {str(lbl["name"]) for lbl in (issue.get("labels") or [])}
    is_pr = "pull_request" in issue
    lang = detect_language(str(issue.get("title") or ""), f"{issue.get('body') or ''}\n{comment_body}")

    if (
        not is_pr
        and "needs-more-info" in existing_labels
        and comment_author.casefold() == issue_author.casefold()
        and not parse_slash_commands(comment_body)
    ):
        if len(re.sub(r"\s+", "", comment_body)) >= 12 or _body_has_diagnostic_evidence(comment_body):
            client.remove_label(number, "needs-more-info")
            if "needs-triage" not in existing_labels:
                client.add_labels(number, ["needs-triage"])
            client.add_comment_reaction(comment_id, "eyes")

    commands = parse_slash_commands(comment_body)
    if not commands or not is_maintainer(comment_assoc):
        return

    any_ok = False
    any_err = False
    for cmd in commands:
        if _execute_slash_command(client=client, cmd=cmd, number=number, is_pr=is_pr, lang=lang):
            any_ok = True
        else:
            any_err = True
    if any_err and not any_ok:
        client.add_comment_reaction(comment_id, "confused")
    elif any_ok:
        client.add_comment_reaction(comment_id, "rocket")


def _execute_slash_command(
    *,
    client: GitHubClient,
    cmd: SlashCommand,
    number: int,
    is_pr: bool,
    lang: str,
) -> bool:
    name, args = cmd.name, cmd.args

    if name in {"needs-info", "need-info", "more-info"}:
        client.add_labels(number, ["needs-more-info"])
        client.remove_label(number, "needs-triage")
        if lang == "zh":
            msg = (f"需要补充更多信息以便继续排查：{args}\n\n" if args else "请补充 Windows/QEMU 版本、`viogpu-ctl info` 输出及相关诊断日志。\n\n")
            msg += "> 回复补充信息后，机器人会自动移除 `needs-more-info` 标签。"
        else:
            msg = (f"Additional information needed: {args}\n\n" if args else "Please provide Windows/QEMU versions, `viogpu-ctl info`, and logs.\n\n")
            msg += "> Reply with the details and the bot will remove `needs-more-info` automatically."
        client.create_comment(number, msg)
        return True

    if name in {"duplicate", "dup"}:
        m = re.search(r"#?(\d+)", args)
        if not m:
            client.create_comment(number, "用法：`/duplicate #123`" if lang == "zh" else "Usage: `/duplicate #123`")
            return False
        target = int(m.group(1))
        client.add_labels(number, ["duplicate"])
        client.remove_label(number, "needs-triage")
        msg = f"此问题与 #{target} 重复，请移步 #{target} 跟进。" if lang == "zh" else f"Closing as a duplicate of #{target}."
        client.create_comment(number, msg)
        client.update_issue_state(number, "closed", None if is_pr else "duplicate")
        return True

    if name in {"wontfix", "invalid"}:
        client.add_labels(number, [name])
        client.remove_label(number, "needs-triage")
        if args:
            client.create_comment(number, f"标记为 `{name}` 并关闭：{args}" if lang == "zh" else f"Closing as `{name}`: {args}")
        client.update_issue_state(number, "closed", None if is_pr else "not_planned")
        return True

    if name == "close":
        reason: str | None = None if is_pr else "completed"
        note = args
        if not is_pr and args:
            first, _, rest = args.partition(" ")
            if first.lower() in {"completed", "not_planned", "not-planned"}:
                reason = "not_planned" if first.lower().startswith("not") else "completed"
                note = rest.strip()
        if note:
            client.create_comment(number, note)
        client.remove_label(number, "needs-triage")
        client.update_issue_state(number, "closed", reason)
        return True

    if name == "reopen":
        client.update_issue_state(number, "open")
        client.remove_label(number, "stale")
        return True

    if name == "label":
        requested = parse_label_args(args)
        if not requested:
            client.create_comment(number, "用法：`/label bug area/d3d12`" if lang == "zh" else "Usage: `/label bug area/d3d12`")
            return False
        repo_labels = client.get_repo_labels_map()
        valid = [repo_labels[item.casefold()] for item in requested if item.casefold() in repo_labels]
        unknown = [item for item in requested if item.casefold() not in repo_labels]
        if valid:
            client.add_labels(number, valid)
            if any(lbl in TYPE_LABELS for lbl in valid):
                client.remove_label(number, "needs-triage")
        if unknown:
            bad = ", ".join(f"`{u}`" for u in unknown)
            client.create_comment(number, f"⚠️ 未知标签：{bad}" if lang == "zh" else f"⚠️ Unknown label(s): {bad}")
        return bool(valid)

    if name in {"unlabel", "remove-label"}:
        requested = parse_label_args(args)
        if not requested:
            return False
        repo_labels = client.get_repo_labels_map()
        for item in requested:
            client.remove_label(number, repo_labels.get(item.casefold(), item))
        return True

    if name == "pin":
        client.add_labels(number, ["pinned"])
        client.remove_label(number, "stale")
        return True

    if name == "unpin":
        client.remove_label(number, "pinned")
        return True

    if name == "triage":
        if is_pr:
            handle_pr_triage(client, client.get_pull(number), action="synchronize")
        else:
            handle_issue_triage(client, client.get_issue(number), action="edited", force_comment=True)
        return True

    if name in {"help", "bot-help"}:
        help_text = (
            "### 🤖 virtio-gpu-win 维护者机器人指令\n\n"
            "| 指令 | 作用 |\n|---|---|\n"
            "| `/needs-info [说明]` | 标记 `needs-more-info` 并提醒补充环境/诊断信息 |\n"
            "| `/duplicate #N` | 标记 `duplicate`、关联原 Issue 并关闭 |\n"
            "| `/wontfix [原因]` / `/invalid [原因]` | 打标并以 `not_planned` 关闭 |\n"
            "| `/close [completed\\|not_planned] [说明]` | 关闭 Issue / PR |\n"
            "| `/reopen` | 重新打开并移除 `stale` |\n"
            "| `/label <标签...>` / `/unlabel <标签...>` | 添加或移除仓库标签 |\n"
            "| `/pin` / `/unpin` | 豁免/恢复 `stale` 自动关闭 |\n"
            "| `/triage` | 重新执行自动打标与摘要刷新 |"
            if lang == "zh"
            else "### 🤖 virtio-gpu-win Maintainer Bot Commands\n\n"
            "| Command | Action |\n|---|---|\n"
            "| `/needs-info [reason]` | Add `needs-more-info` and ask for diagnostics |\n"
            "| `/duplicate #N` | Mark duplicate of `#N` and close |\n"
            "| `/wontfix [reason]` / `/invalid [reason]` | Label and close as `not_planned` |\n"
            "| `/close [completed\\|not_planned] [reason]` | Close the issue or PR |\n"
            "| `/reopen` | Reopen and remove `stale` |\n"
            "| `/label <labels...>` / `/unlabel <labels...>` | Add or remove repository labels |\n"
            "| `/pin` / `/unpin` | Toggle `pinned` (exempt from stale auto-close) |\n"
            "| `/triage` | Re-run auto-labeling and refresh bot summary |"
        )
        client.create_comment(number, help_text)
        return True

    return False


def run_pr_title_check(event: dict[str, Any]) -> int:
    pr = event.get("pull_request") or {}
    title = str(pr.get("title") or "")
    draft = bool(pr.get("draft"))
    valid, cc_type, cc_scope = check_conventional_title(title)
    summary_path = os.environ.get("GITHUB_STEP_SUMMARY")
    if valid:
        scope_part = f"({cc_scope})" if cc_scope else ""
        msg = f"PR title matches Conventional Commits: `{cc_type}{scope_part}` — `{title}`"
        print(msg)
        if summary_path:
            with open(summary_path, "a", encoding="utf-8") as fh:
                fh.write(f"### PR Title Check\n- ✅ {msg}\n")
        return 0

    guidance = (
        f"PR title '{title}' does not follow Conventional Commits "
        "(expected `feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert(optional-scope): description`, "
        "e.g. `fix(d3d12): bind virgl UBO slots at CONST[slot+1]`)."
    )
    if draft:
        print(f"::warning::{guidance} (allowed while PR is Draft)")
        return 0
    print(f"::error::{guidance}")
    return 1


def dispatch_event(client: GitHubClient, event_name: str, event: dict[str, Any]) -> None:
    action = str(event.get("action") or "")
    if event_name == "issues" and action in {"opened", "edited", "reopened"}:
        handle_issue_triage(client, event["issue"], action=action)
    elif event_name in {"pull_request_target", "pull_request"} and action in {
        "opened", "edited", "reopened", "synchronize", "ready_for_review"
    }:
        handle_pr_triage(client, event["pull_request"], action=action)
    elif event_name == "issue_comment" and action == "created":
        handle_issue_comment(client, event)
    elif event_name == "workflow_run":
        handle_workflow_run(client, event)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="virtio-gpu-win Issue/PR automation bot")
    parser.add_argument("--check-pr-title", action="store_true")
    parser.add_argument("--event-name", default=os.environ.get("GITHUB_EVENT_NAME", ""))
    parser.add_argument("--event-path", default=os.environ.get("GITHUB_EVENT_PATH", ""))
    parser.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", ""))
    args = parser.parse_args(argv)

    if not args.event_path:
        raise BotApiError("Missing --event-path or GITHUB_EVENT_PATH.")
    event = json.loads(Path(args.event_path).read_text(encoding="utf-8"))
    if args.check_pr_title:
        return run_pr_title_check(event)
    if not args.repo:
        raise BotApiError("Missing --repo or GITHUB_REPOSITORY.")
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN") or ""
    if not token:
        raise BotApiError("Missing GITHUB_TOKEN or GH_TOKEN environment variable.")
    dispatch_event(GitHubClient(repo=args.repo, token=token), args.event_name, event)
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except BotApiError as exc:
        print(f"::error::{exc}", file=sys.stderr)
        raise SystemExit(1)
