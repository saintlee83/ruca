#!/usr/bin/env python3
"""Assign every name in the current Orca catalog to one backend work batch."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re
import runpy

HERE = Path(__file__).resolve().parent
RUNTIME = runpy.run_path(str(HERE / "runtime-coverage.py"))
CURRENT = "d0c61eb25f5b90493bde38a128ef994621b69212"
DOCUMENT = HERE / "rpc-batches.md"
# Order by dependency and local usability. Namespaces are deliberately
# explicit. A new namespace must be assigned before advancing the pin.
BATCHES = (
    ("Runs, workers and schedules", "orchestration automation agentTeams"),
    ("Terminals and worktrees", "terminal terminalDaemon worktree workspacePorts"),
    ("Native agents and conversation tools", "agent agentHooks agentSession agentSessionAttachment aiVault preflight"),
    ("Git, projects and files", "git repo folderWorkspace project projectGroup projectHostSetup reference files workspaceCleanup workspaceSpace"),
    ("Bot conversations, activity and the sidebar", "bots agentActivity nativeChat sidebarInputs sidebarSession"),
    ("Hosting services and connectors", "github gitlab hostedReview jira linear bitbucket connector google webhooks"),
    ("Host management, pairing and updates", "host environment diagnostics runtime runtimeEnvironment ssh orcad pairing pairedServerAsks network updater agentCliUpdate managedRuntime managedServer stats status usage"),
    ("Accounts, skills, plugins and MCP", "accounts orcaAccount skills plugins mcpServers"),
    ("Mobile clients and sharing", "mobileRelay mobileWeb botShare sharedBots clipboard artifacts notifications"),
    ("Desktop windows, layout and settings", "desktop window session layout settings ui markdown linkPreview"),
    ("Browser integration", "browser desktopBrowserBridge"),
    ("Computer, emulator and speech", "computer emulator speech"),
)


# Keep the original workflow assessments stable. For each newly declared
# name we separately classify where the feature runs. This planning choice
# does not assign a workflow completion status. Cross-client displays,
# mobile surfaces and client event channels follow the earlier Shared scope.
NEW_SCOPES = {
    "Headless": {
        "accounts": (
            "antigravityLoginSubscribe antigravityLoginUnsubscribe antigravityMoveUnheldTerminals "
            "antigravityReadCurrent antigravityRename antigravityReorder deepseekClearApiKey "
            "deepseekCredentialsStatus deepseekSaveApiKey useClaudeResetGrant"
        ),
        "agent": "send wait",
        "agentCliUpdate": "autoPlan autoReceipts autoResult autoRun consentGet consentSet",
        "agentSession": "backgroundCommand queuedMessagesSendAll rewindCheckpoint signInEnv",
        "agentSessionAttachment": "uploadStream",
        "automation": "cancelRun",
        "bitbucket": "connect disconnect status",
        "bots": (
            "asks discord.disconnect discord.guilds discord.install discord.join discord.people "
            "discord.setDefaultBot discord.state discord.unlink groups.renameThread groups.turnRows "
            "imessage.setup items.owner.mark items.owner.reassign items.reassign lark.cancelQr "
            "lark.checkApproval lark.completePairing lark.connectManual lark.disconnect "
            "lark.exportDiagnostics lark.people lark.pollQr lark.startQr lark.state links.list "
            "links.unlink offer.abandon offer.answer offer.create offer.lookup offer.reservation "
            "offer.reserve offer.settle slack.setUpAppForAccount teamShares.add teamShares.remove "
            "teamShares.resend telegram.cancelPairing telegram.checkPrivacy telegram.claimState "
            "telegram.clearWebhookAndConnect telegram.connectToken telegram.disconnect "
            "telegram.exportDiagnostics telegram.people telegram.pollPairing telegram.retry "
            "telegram.startPairing telegram.state tools.setHostMcpServers"
        ),
        "connector": "leaveThread postOwner wakeReplyPlace",
        "files": "uploadBegin uploadCommit",
        "folderWorkspace": "show",
        "git": (
            "continueRebase localBaseBranchSyncStatus rebaseAutoStash syncLocalBaseBranch "
            "taskFolderCommitMember taskFolderMemberDiff taskFolderPushMember taskFolderStatus "
            "undoLocalBaseBranchSync"
        ),
        "github": "repoIssueSource",
        "google": "bot.connected",
        "hostedReview": "detectProvider",
        "mcpServers": (
            "add agentFiles.allow cancelProblems connect copy details discover list move previewPaste "
            "problems remove sessions.restart sessions.stale setAgentEnabled setSharedProcess "
            "setWorkspaces signIn.cancel signIn.finish signIn.start signIn.wait signOut update"
        ),
        "orchestration": "brief",
        "pairedServerAsks": "servers setServerAccess",
        "pairing": (
            "delegatedMobileDevice.createOffer getDirectEndpoints listDevices "
            "pairedDesktop.createMobileOffer pairedDesktop.listMobile pairedDesktop.revokeMobile "
            "revokeDevice"
        ),
        "preflight": "agentModels",
        "project": "checkSecretsReadiness deleteSecretBinding listSecretBindings setSecretBinding",
        "repo": "cloneCancel cloneCancellable",
        "updater": "restartImpact",
        "workspaceCleanup": (
            "applyRules deleteOldOrcaChats getCachedScan oldOrcaChats orcaChatHistoryDiskUsage "
            "scanStream"
        ),
        "workspaceSpace": "analyze analyzeStream cancel getAnalysisPage getCachedAnalysis",
        "worktree": "autoName.availability autoName.dismiss autoName.retry autoName.wait",
    },
    "Shared": {
        "agentActivity": "mark marks orchestration",
        "agentHooks": "getClaudeSideloadPolicy status",
        "agentSession": (
            "earlierOperations find liveTextShown mcpAppCallTool mcpAppDocument mcpAppReadResource "
            "mcpAppSetModelContext readVisualImage resumeUsageLimitContinue setTargetSelection"
        ),
        "artifacts": "mobileAvailability mobileList",
        "botShare": "provisionPhone revokePhone",
        "bots": "avatar.slackIcon.upload avatar.slackIcon.wanted chats.adoptContinuedHome chats.open",
        "browser": (
            "downloadCopyStream grab.navigate grab.pickedPresent profileClearCookies "
            "profileCookieRefreshSource profileImportSitesFromBrowser profileListSourceSites "
            "profileRefreshCookies readPrintPdf releaseDownloadCopy releasePrintPdf setSiteFitWidth"
        ),
        "desktopBrowserBridge": "setUnroutedStatus",
        "files": "hostPathsExist",
        "linkPreview": "image",
        "mobileRelay": "hosts.unwatchRows",
        "network": "portForward",
        "project": "readInlineIcons",
        "runtime": "clientEvents.claimLegacyJournalRetirement",
        "session": "tabs.openFile tabs.reopenClosed",
        "sharedBots": "phone.accept phone.decline phone.list phone.provision",
    },
    "App": {
        "desktop": "openMobilePairing",
        "ui": "mutateOrcaHookTrust setWorkspaceNotificationMuted",
        "window": "claim destinations focus list moveTabs release",
    },
}


def assign_scopes(workflows, old, current):
    earlier = {scope: set() for scope in NEW_SCOPES}
    assigned = set()
    for row in workflows:
        for method in row["methods"]:
            if method in assigned:
                raise ValueError(f"Multiple workflow assignments for {method}")
            earlier[row["scope"]].add(method)
            assigned.add(method)
    if assigned != old:
        raise ValueError(f"Check the earlier workflow assignments for {sorted(old ^ assigned)}")
    scopes = {scope: names & current for scope, names in earlier.items()}
    added = set()
    for scope, groups in NEW_SCOPES.items():
        for namespace, methods in groups.items():
            for suffix in methods.split():
                method = f"{namespace}.{suffix}"
                if method in added or method in old:
                    raise ValueError(f"Duplicate scope assignment for {method}")
                added.add(method)
                scopes[scope].add(method)
    if added != current - old:
        raise ValueError(f"Check new scope assignments for {sorted(added ^ (current - old))}")
    return earlier, scopes


# Initial route counts on the December 21 Ruca baseline, counted against
# CURRENT. These totals stay fixed when the current host adds a route.
INITIAL_COMMIT = "e9815ad22562322402a2c246b1e7c2635280a552"
INITIAL_BATCHES = (38, 48, 59, 128, 60, 172, 41, 33, 12, 5, 0, 0)
INITIAL_SCOPES = {"Headless": 525, "Shared": 71, "App": 0}


def inventory(checkout, revision):
    text = RUNTIME["git"](checkout, "show", f'{revision}:{RUNTIME["CATALOG"]}')
    matches = re.findall(r"^  '([\w.]+)':", text, re.M)
    if not matches or len(matches) != len(set(matches)):
        raise ValueError(f"Invalid or duplicate method in {revision}")
    return set(matches)


def counts(names, dispatched):
    return {"total": len(names), "routed": len(names & dispatched), "remaining": len(names - dispatched)}


def report(checkout):
    old = inventory(checkout, RUNTIME["UPSTREAM"])
    current = inventory(checkout, CURRENT)
    dispatched = RUNTIME["dispatch_names"]()
    index = {}
    for n, (_, namespaces) in enumerate(BATCHES, 1):
        for ns in namespaces.split():
            if ns in index:
                raise ValueError(f"Duplicate batch assignment for {ns}")
            index[ns] = n
    namespaces = {name.partition(".")[0] for name in current}
    if index.keys() != namespaces:
        raise ValueError(f"Check the batch scope for {sorted(index.keys() ^ namespaces)}")
    audit, _ = RUNTIME["audit"](checkout)
    earlier, scopes = assign_scopes(audit["workflows"], old, current)
    if len(INITIAL_BATCHES) != len(BATCHES) or sum(INITIAL_BATCHES) != sum(INITIAL_SCOPES.values()):
        raise ValueError("Review the starting batch and scope counts")
    batches = []
    for n, (title, groups) in enumerate(BATCHES, 1):
        names = {method for method in current if index[method.partition(".")[0]] == n}
        batches.append(dict(batch=n, title=title, namespaces=groups.split(),
                            **counts(names, dispatched), initial=INITIAL_BATCHES[n-1],
                            scopes={k: counts(v & names, dispatched) for k, v in scopes.items()},
                            methods=sorted(names),
                            missing=sorted(names - dispatched)))
    if sum(r["total"] for r in batches) != len(current):
        raise ValueError("Incomplete batch inventory")
    baseline = {k: counts(v, dispatched) for k, v in earlier.items()}
    by_scope = {k: dict(**counts(v, dispatched), initial=INITIAL_SCOPES[k],
                        methods=sorted(v), missing=sorted(v - dispatched)) for k, v in scopes.items()}
    return dict(current_commit=CURRENT, baseline_commit=RUNTIME["UPSTREAM"],
                current=dict(**counts(current, dispatched), initial=sum(INITIAL_BATCHES)),
                initial_commit=INITIAL_COMMIT, scopes=by_scope, baseline=counts(old, dispatched),
                baseline_scopes=baseline, added=sorted(current-old), removed=sorted(old-current),
                routed_removed=sorted((old-current) & dispatched), routed_added=sorted((current-old) & dispatched),
                outside_catalog=sorted(dispatched-current), batches=batches)


def ratio(row):
    return f'{row["routed"]/row["total"]:.1%}'


def changes(results):
    """Verify the frozen denominator against Git, without executing historical code."""
    before = RUNTIME["dispatch_names"](INITIAL_COMMIT)
    groups = []
    for group in [*results["batches"], *results["scopes"].values()]:
        started = before.intersection(group["methods"])
        if len(started) != group["initial"]:
            raise ValueError(f'Baseline count changed for {group.get("title", "a scope")}. '
                             'Review the dispatcher patterns and pinned commit.')
        if "batch" not in group:
            continue
        current = set(group["methods"]) - set(group["missing"])
        groups.append(dict(batch=group["batch"], title=group["title"], initial=len(started),
                           current=len(current), added=sorted(current - started),
                           removed=sorted(started - current)))
    return dict(initial_commit=INITIAL_COMMIT, catalog_commit=CURRENT, batches=groups)


def dashboard(results):
    # Supply only public method names, counts and revisions. The standalone
    # file contains no profile information, paths or build logs.
    diff = changes(results)
    labels = [
        "실행·워커·예약", "터미널·작업트리", "에이전트·대화", "Git·프로젝트·파일",
        "봇·활동·사이드바", "코드 호스팅·연동", "호스트·페어링·업데이트", "계정·스킬·플러그인·MCP",
        "모바일·공유", "데스크톱 창·레이아웃·설정", "브라우저 연동", "기기·에뮬레이터·음성",
    ]
    scopes = {m: k for k, v in results["scopes"].items() for m in v["methods"]}
    data = {k: results[k] for k in ("current_commit", "baseline_commit", "initial_commit",
                                    "current", "baseline", "baseline_scopes")}
    data["added_count"] = len(results["added"])
    data["removed_count"] = len(results["removed"])
    data["groups"] = []
    data["rows"] = []
    for label, group, delta in zip(labels, results["batches"], diff["batches"], strict=True):
        added, removed, missing = map(set, (delta["added"], delta["removed"], group["missing"]))
        data["groups"].append([label, group["initial"], group["routed"], group["total"]])
        for method in group["methods"]:
            state = "new" if method in added else "lost" if method in removed else (
                "missing" if method in missing else "existing")
            data["rows"].append([method, group["batch"], scopes[method], state])
    template = (HERE / "rpc-report.html.in").read_text(encoding="utf-8")
    payload = json.dumps(data, ensure_ascii=False, separators=(",", ":")).replace("<", "\\u003c")
    marker = "/* INVENTORY */ null"
    if template.count(marker) != 1:
        raise ValueError("Missing or ambiguous report template insertion point")
    return template.replace(marker, payload, 1)


def document(r):
    table = RUNTIME["table"]
    total = r["current"]
    newer = r["current_commit"]
    older = r["baseline_commit"]
    link = f'https://github.com/stablyai/orca/blob/{newer}/{RUNTIME["CATALOG"]}'
    out = [
        "# RPC progress by implementation batch", "",
        f'The [current reference]({link}) declares **{total["total"]:,} RPC names**. '
        f'The Ruca host routes **{total["routed"]:,} ({ratio(total)})** and has '
        f'**{total["remaining"]:,}** without a matching route.', "",
        "Each upstream method belongs to one batch. An existing route can still have a smaller scope, "
        "a different request shape or additional operator approval requirements. "
        "See the [implementation plan](backend-plan.md) for tested outcomes.", "",
        "## Current reference", "",
        f'Change compares the same upstream catalog at the start of this work (Ruca `{r["initial_commit"][:12]}`) '
        "and in this checkout. It measures the change in routed names. "
        "Functional parity needs separate tests for behavior, permissions and client support.", "",
    ]

    def metrics(row):
        return [row["routed"], row["total"], row["remaining"], ratio(row),
                f'{row["routed"] - row["initial"]:+d}']

    columns = ["Routed", "Declared", "Missing", "Coverage", "Change"]
    scope_rows = [[name, *metrics(item)] for name, item in r["scopes"].items()]
    out += table(["Scope", *columns], scope_rows + [["**Total**", *metrics(total)]])
    out += ["", "The headless scope covers tasks usable without a GUI. Shared methods coordinate client displays, "
            "devices or session state. App methods manage windows and UI actions. "
            "Names retained from the earlier catalog keep their [workflow scope](remaining-features.md). "
            "The generator assigns a planning scope to each new name and checks for omissions or duplicates. "
            "New names still need a separate workflow review.", "", "## Batch progress", ""]
    rows = [[b["batch"], b["title"], *metrics(b)] for b in r["batches"]]
    rows.append(["", "**Total**", *metrics(total)])
    out += table(["Batch", "Area", *columns], rows)
    out += ["", "## Comparison with the earlier reference", "",
            f'Orca added {len(r["added"])} names and removed {len(r["removed"])}. '
            f'Ruca routes {len(r["routed_added"])} of the additions and retains '
            f'{len(r["routed_removed"])} routes removed from Orca. '
            "Both rows below use the same current Rust sources.", ""]
    out += table(["Catalog", "Routed", "Declared", "Missing", "Coverage"],
                 [[f"`{commit[:12]}`", row["routed"], row["total"], row["remaining"], ratio(row)]
                  for commit, row in ((newer, total), (older, r["baseline"]))])
    out += ["", f'The [workflow audit](remaining-features.md) classifies the earlier catalog `{older[:12]}`. '
            "The following scope counts use that catalog.", ""]
    out += table(["Earlier scope", "Routed", "Declared", "Missing", "Coverage"],
                 [[scope, row["routed"], row["total"], row["remaining"], ratio(row)]
                  for scope, row in r["baseline_scopes"].items()])
    out += ["", "## Outstanding methods", "",
            "The method suffixes below are grouped by namespace. "
            "For example, `run` in `orchestration` means `orchestration.run`.", ""]
    for b in r["batches"]:
        out += [f'### {b["batch"]}. {b["title"]}', ""]
        pending = Counter(s.partition(".")[0] for s in b["missing"])
        for ns in sorted(pending):
            names = [f'`{m.partition(".")[2]}`' for m in b["missing"] if m.partition(".")[0] == ns]
            out.append(f'- **{ns}** ({pending[ns]}) — ' + ", ".join(names))
        if not pending:
            out.append("All names have a route. Functional verification remains separate.")
        out.append("")
    out += ["## Reproduce", "",
            "Use a local Orca checkout containing both commits. The JSON inventory includes every assigned "
            "method, new and removed names, and Ruca-specific routes excluded from the total. "
            "With Ruca history available, `--changes` checks the starting figures against Git and lists "
            "the exact routes gained or lost on the same Orca catalog.", "",
            "```sh",
            "python3 docs/rpc-batches.py ../ref/orca --check",
            "python3 docs/rpc-batches.py ../ref/orca --changes",
            "python3 docs/rpc-batches.py ../ref/orca --html > rpc-report.html",
            "python3 docs/rpc-batches.py ../ref/orca --missing --scope headless --batch 3",
            "python3 docs/rpc-batches.py ../ref/orca > rpc-batches.json",
            "python3 docs/rpc-batches.py ../ref/orca --markdown > docs/rpc-batches.md",
            "```", ""]
    return "\n".join(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference_checkout", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--markdown", action="store_true")
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--changes", action="store_true", help="compare with the initial Ruca commit")
    mode.add_argument("--html", action="store_true", help="write the standalone Korean progress dashboard")
    mode.add_argument("--missing", action="store_true", help="list missing RPC names")
    parser.add_argument("--batch", type=int, choices=range(1, len(BATCHES)+1))
    parser.add_argument("--scope", choices=[k.lower() for k in NEW_SCOPES])
    args = parser.parse_args()
    if (args.batch or args.scope) and not args.missing:
        parser.error("--batch and --scope require --missing")
    results = report(args.reference_checkout)
    if args.check:
        if not DOCUMENT.is_file() or DOCUMENT.read_text(encoding="utf-8") != document(results):
            raise SystemExit(f"{DOCUMENT.name} is stale. Regenerate it with --markdown")
        print(f'{DOCUMENT.name} verified {results["current"]["total"]} distinct names across {len(BATCHES)} batches')
    elif args.markdown:
        print(document(results), end="")
    elif args.changes:
        print(json.dumps(changes(results), ensure_ascii=False, indent=2))
    elif args.html:
        print(dashboard(results), end="")
    elif args.missing:
        included = set(results["scopes"][args.scope.title()]["missing"]) if args.scope else None
        for batch in results["batches"]:
            if not args.batch or args.batch == batch["batch"]:
                for name in batch["missing"]:
                    if included is None or name in included:
                        print(name)
    else:
        print(json.dumps(results, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
