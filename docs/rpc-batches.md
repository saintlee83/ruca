# RPC progress by implementation batch

The [current reference](https://github.com/stablyai/orca/blob/d0c61eb25f5b90493bde38a128ef994621b69212/src/shared/rpc-contract/rpc-params-catalog.generated.ts) declares **1,363 RPC names**. The Ruca host routes **677 (49.7%)** and has **686** without a matching route.

Each upstream method belongs to one batch. An existing route can still have a smaller scope, a different request shape or additional operator approval requirements. See the [implementation plan](backend-plan.md) for tested outcomes.

## Current reference

Change compares the same upstream catalog at the start of this work (Ruca `e9815ad22562`) and in this checkout. It measures the change in routed names. Functional parity needs separate tests for behavior, permissions and client support.

| Scope | Routed | Declared | Missing | Coverage | Change |
| --- | --- | --- | --- | --- | --- |
| Headless | 597 | 931 | 334 | 64.1% | +72 |
| Shared | 80 | 414 | 334 | 19.3% | +9 |
| App | 0 | 18 | 18 | 0.0% | +0 |
| **Total** | 677 | 1363 | 686 | 49.7% | +81 |

The headless scope covers tasks usable without a GUI. Shared methods coordinate client displays, devices or session state. App methods manage windows and UI actions. Names retained from the earlier catalog keep their [workflow scope](remaining-features.md). The generator assigns a planning scope to each new name and checks for omissions or duplicates. New names still need a separate workflow review.

## Batch progress

| Batch | Area | Routed | Declared | Missing | Coverage | Change |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | Runs, workers and schedules | 65 | 73 | 8 | 89.0% | +27 |
| 2 | Terminals and worktrees | 53 | 84 | 31 | 63.1% | +5 |
| 3 | Native agents and conversation tools | 67 | 102 | 35 | 65.7% | +8 |
| 4 | Git, projects and files | 147 | 175 | 28 | 84.0% | +19 |
| 5 | Bot conversations, activity and the sidebar | 71 | 213 | 142 | 33.3% | +11 |
| 6 | Hosting services and connectors | 174 | 220 | 46 | 79.1% | +2 |
| 7 | Host management, pairing and updates | 47 | 82 | 35 | 57.3% | +6 |
| 8 | Accounts, skills, plugins and MCP | 36 | 134 | 98 | 26.9% | +3 |
| 9 | Mobile clients and sharing | 12 | 37 | 25 | 32.4% | +0 |
| 10 | Desktop windows, layout and settings | 5 | 55 | 50 | 9.1% | +0 |
| 11 | Browser integration | 0 | 141 | 141 | 0.0% | +0 |
| 12 | Computer, emulator and speech | 0 | 47 | 47 | 0.0% | +0 |
|  | **Total** | 677 | 1363 | 686 | 49.7% | +81 |

## Comparison with the earlier reference

Orca added 209 names and removed 5. Ruca routes 47 of the additions and retains 4 routes removed from Orca. Both rows below use the same current Rust sources.

| Catalog | Routed | Declared | Missing | Coverage |
| --- | --- | --- | --- | --- |
| `d0c61eb25f5b` | 677 | 1363 | 686 | 49.7% |
| `5340578cddee` | 634 | 1159 | 525 | 54.7% |

The [workflow audit](remaining-features.md) classifies the earlier catalog `5340578cddee`. The following scope counts use that catalog.

| Earlier scope | Routed | Declared | Missing | Coverage |
| --- | --- | --- | --- | --- |
| Headless | 559 | 783 | 224 | 71.4% |
| Shared | 75 | 367 | 292 | 20.4% |
| App | 0 | 9 | 9 | 0.0% |

## Outstanding methods

The method suffixes below are grouped by namespace. For example, `run` in `orchestration` means `orchestration.run`.

### 1. Runs, workers and schedules

- **orchestration** (8) — `approvalAnswer`, `callerShow`, `federationRead`, `partyOpen`, `peerRunCancel`, `reset`, `workerChatTouch`, `workerTerminalUserInput`

### 2. Terminals and worktrees

- **terminal** (24) — `adoptOrphans`, `clearBuffer`, `close`, `closeAll`, `closeTab`, `createAgentSession`, `ensureAgentSession`, `focus`, `getAutoRestoreFit`, `getDisplayMode`, `inferCodexQuestionSkip`, `readKittyFile`, `recoverPane`, `rename`, `restoreFit`, `reveal`, `setAutoRestoreFit`, `setDisplayMode`, `setPaneTitle`, `setViewerColors`, `sleep`, `split`, `subscribeClaudeAgentViews`, `viewClaudeAgent`
- **terminalDaemon** (2) — `restartSevered`, `severedStatus`
- **worktree** (5) — `adoptProvisionedRoot`, `forceDeleteBranch`, `releaseBotHome`, `runApprovedSetup`, `teardownMissingTerminals`

### 3. Native agents and conversation tools

- **agentHooks** (3) — `getClaudeSideloadPolicy`, `prepareCodexForWslPane`, `status`
- **agentSession** (32) — `accountUsage`, `acknowledgeAttention`, `agents`, `approveAutoReviewDenial`, `backgroundCommand`, `cancelUsageLimitContinue`, `continuationContext`, `currentRequests`, `delete`, `earlierOperations`, `handoffStatus`, `liveTextShown`, `mcp`, `mcpAppCallTool`, `mcpAppDocument`, `mcpAppReadResource`, `mcpAppSetModelContext`, `readVisual`, `readVisualImage`, `restartLaunchSettled`, `resumeUsageLimitContinue`, `reveal`, `rewind`, `rewindCheckpoint`, `sendRecorded`, `setTargetSelection`, `signInEnv`, `skipAsyncQuestions`, `sleepWorkspace`, `subscribeAvailability`, `subscribeTurnCompletions`, `toolCaller`

### 4. Git, projects and files

- **files** (2) — `open`, `openDiff`
- **git** (10) — `abortMerge`, `abortRebase`, `continueRebase`, `forkSync`, `push`, `rebaseAutoStash`, `rebaseFromBase`, `sequencerAbort`, `taskFolderCommitMember`, `taskFolderPushMember`
- **project** (6) — `checkSecretsReadiness`, `deleteSecretBinding`, `listSecretBindings`, `readInlineIcons`, `setSecretBinding`, `update`
- **projectHostSetup** (5) — `clone`, `create`, `delete`, `setupExistingFolder`, `update`
- **repo** (2) — `cloneCancel`, `cloneCancellable`
- **workspaceCleanup** (3) — `applyRules`, `deleteOldOrcaChats`, `oldOrcaChats`

### 5. Bot conversations, activity and the sidebar

- **bots** (128) — `access.decide`, `access.list`, `access.redeem`, `asks`, `avatar.slackIcon.upload`, `avatar.slackIcon.wanted`, `chat.reset`, `chats.adoptContinuedHome`, `chats.open`, `composio.add`, `composio.cancelConnect`, `composio.checkLimit`, `composio.connect`, `composio.declineKey`, `composio.disconnect`, `composio.events`, `composio.eventsByHand`, `composio.eventsStatus`, `composio.key`, `composio.remove`, `composio.removeKey`, `composio.setKey`, `composio.setUpEvents`, `composio.setup`, `composio.startSetup`, `connect.cancel`, `connect.redeem`, `connect.start`, `connect.wait`, `connector.offer`, `connectors`, `createOffer`, `discord.disconnect`, `discord.guilds`, `discord.install`, `discord.join`, `discord.people`, `discord.setDefaultBot`, `discord.state`, `discord.unlink`, `github.setDefaultBot`, `github.state`, `github.unlink`, `github.users`, `googleSetup.answer`, `googleSetup.importHostKey`, `googleSetup.read`, `googleSetup.start`, `googleSetup.write`, `imessage.setup`, `import.done`, `import.plan`, `import.sources`, `items.reassign`, `kickoff.retry`, `lark.cancelQr`, `lark.checkApproval`, `lark.completePairing`, `lark.connectManual`, `lark.disconnect`, `lark.exportDiagnostics`, `lark.people`, `lark.pollQr`, `lark.startQr`, `lark.state`, `linear.members`, `linear.setDefaultBot`, `linear.state`, `linear.unlink`, `links.list`, `links.unlink`, `lookAround.set`, `offer.abandon`, `offer.answer`, `offer.create`, `offer.lookup`, `offer.reservation`, `offer.reserve`, `offer.settle`, `share.prepare`, `share.publish`, `share.review`, `share.status`, `share.stop`, `share.view`, `skillProjects.scan`, `slack.adoptApp`, `slack.forgetGrant`, `slack.handOff`, `slack.members`, `slack.remove`, `slack.saveGrant`, `slack.setPostAs`, `slack.setUpApp`, `slack.setUpAppForAccount`, `slack.state`, `suggest`, `takeOver`, `teamShares.add`, `teamShares.remove`, `teamShares.resend`, `telegram.cancelPairing`, `telegram.checkPrivacy`, `telegram.claimState`, `telegram.clearWebhookAndConnect`, `telegram.connectToken`, `telegram.disconnect`, `telegram.exportDiagnostics`, `telegram.people`, `telegram.pollPairing`, `telegram.retry`, `telegram.startPairing`, `telegram.state`, `templates.suggest`, `tidyUp.get`, `tidyUp.now`, `tidyUp.undo`, `tools.cancelProblems`, `tools.connect`, `tools.finishSignIn`, `tools.problems`, `tools.setHostMcpServers`, `tools.signIn.cancel`, `tools.signIn.finish`, `tools.signIn.start`, `tools.signIn.wait`, `tools.signInStatus`, `work.forget`
- **nativeChat** (3) — `readSession`, `subscribe`, `unsubscribe`
- **sidebarInputs** (10) — `activityFacts`, `desktopFacts`, `pairedServerRows`, `read`, `repoIcons`, `reportView`, `reviewFacts`, `temporal`, `workspaceCreations`, `workspaceRows`
- **sidebarSession** (1) — `begin`

### 6. Hosting services and connectors

- **bitbucket** (3) — `connect`, `disconnect`, `status`
- **connector** (9) — `act`, `leaveThread`, `postOwner`, `react`, `reply`, `slackMirror.post`, `slackMirror.set`, `slackMirror.status`, `wakeReplyPlace`
- **google** (26) — `bot.connected`, `bot.set`, `calendar.delete`, `calendar.respond`, `calendar.suggestTime`, `client.export`, `client.import`, `default.set`, `disconnect`, `docs.comment`, `docs.create`, `drive.download`, `drive.mkdir`, `drive.move`, `drive.share`, `drive.upload`, `finishSignIn`, `gmail.attachment`, `gmail.draft`, `gmail.send`, `sheets.append`, `sheets.create`, `sheets.upsert`, `signIn.cancel`, `signIn.start`, `signIn.wait`
- **jira** (3) — `connect`, `disconnect`, `selectSite`
- **linear** (2) — `connect`, `disconnect`
- **webhooks** (3) — `reveal`, `rotate`, `secret`

### 7. Host management, pairing and updates

- **managedRuntime** (3) — `cancel`, `remove`, `subscribe`
- **managedServer** (3) — `cancelStop`, `forget`, `stop`
- **network** (2) — `browserTunnel`, `portForward`
- **orcad** (8) — `migration.abortCatalog`, `migration.abortCatalogByReference`, `migration.catalogState`, `migration.commitCatalog`, `migration.stageBlobChunk`, `migration.stageCatalog`, `migration.stageSnapshotChunk`, `terminalCensus`
- **pairedServerAsks** (2) — `servers`, `setServerAccess`
- **pairing** (10) — `createOffer`, `delegatedMobileDevice.createOffer`, `delegatedMobileDevice.sync`, `getDirectEndpoints`, `listDevices`, `pairedDesktop.createMobileOffer`, `pairedDesktop.listMobile`, `pairedDesktop.revokeMobile`, `registerDeviceKey`, `revokeDevice`
- **runtime** (4) — `clientCapabilities.update`, `clientEvents.claimLegacyJournalRetirement`, `clientEvents.subscribe`, `clientEvents.unsubscribe`
- **runtimeEnvironment** (1) — `wakeRecipeVm`
- **updater** (2) — `install`, `restartImpact`

### 8. Accounts, skills, plugins and MCP

- **accounts** (50) — `addClaudeFromConfigDir`, `addCodexFromHome`, `addDataFromHome`, `antigravityAddCurrent`, `antigravityChatApiKeyClear`, `antigravityChatApiKeySave`, `antigravityChatApiKeyStatus`, `antigravityChatAuthApply`, `antigravityChatAuthDetect`, `antigravityChatAuthGet`, `antigravityChatSignInCancel`, `antigravityChatSignInComplete`, `antigravityChatSignInStart`, `antigravityChatSignInSubscribe`, `antigravityList`, `antigravityLoginSubscribe`, `antigravityLoginUnsubscribe`, `antigravityMoveUnheldTerminals`, `antigravityReadCurrent`, `antigravityRemove`, `antigravityRename`, `antigravityReorder`, `antigravitySelect`, `beginClaudeSignIn`, `cancelClaudeSignIn`, `consumeCodexResetCredit`, `deepseekClearApiKey`, `deepseekCredentialsStatus`, `deepseekSaveApiKey`, `finishClaudeSignIn`, `hostSignInCancel`, `hostSignInStart`, `hostSignInSubmitCode`, `hostSignInWait`, `listData`, `minimaxClearApiKey`, `minimaxClearSessionCookie`, `minimaxCredentialsStatus`, `minimaxSaveApiKey`, `minimaxSaveSessionCookie`, `removeData`, `selectCodexForTarget`, `selectData`, `setHostLaunchEnv`, `subscribe`, `unsubscribe`, `useClaudeResetGrant`, `zcodePlanClearApiKey`, `zcodePlanCredentialsStatus`, `zcodePlanSaveApiKey`
- **mcpServers** (20) — `add`, `agentFiles.allow`, `cancelProblems`, `connect`, `copy`, `discover`, `move`, `problems`, `remove`, `sessions.restart`, `sessions.stale`, `setAgentEnabled`, `setSharedProcess`, `setWorkspaces`, `signIn.cancel`, `signIn.finish`, `signIn.start`, `signIn.wait`, `signOut`, `update`
- **orcaAccount** (9) — `selectOrg`, `signIn.cancel`, `signIn.complete`, `signIn.start`, `signIn.wait`, `signOut`, `status`, `subscribe`, `unsubscribe`
- **plugins** (12) — `devHook`, `devLoad`, `devRequest`, `devUnload`, `open`, `panelAction`, `readPanelEntry`, `restart`, `shot`, `shotChrome`, `shotEditor`, `shotReplay`
- **skills** (7) — `autoUpdateBundledOrca`, `cancelInstall`, `delete`, `executeBundledOrca`, `getInstallProgress`, `install`, `planBundledOrca`

### 9. Mobile clients and sharing

- **artifacts** (2) — `mobileAvailability`, `mobileList`
- **botShare** (2) — `provisionPhone`, `revokePhone`
- **mobileRelay** (4) — `hosts.list`, `hosts.unwatchRows`, `hosts.worktrees`, `projectSections`
- **mobileWeb** (5) — `bundle.brotliRange`, `bundle.chunk`, `bundle.localeCatalog`, `bundle.manifest`, `bundle.range`
- **notifications** (8) — `getMissedSince`, `pushCoverage`, `registerPush`, `reportDesktopPresence`, `subscribe`, `testPush`, `unregisterPush`, `unsubscribe`
- **sharedBots** (4) — `phone.accept`, `phone.decline`, `phone.list`, `phone.provision`

### 10. Desktop windows, layout and settings

- **desktop** (2) — `openMobilePairing`, `openWindowInBackground`
- **layout** (7) — `apply`, `getRemoteSnapshots`, `reopenHeldPanes`, `reportView`, `startWslHeldPanes`, `subscribe`, `unsubscribe`
- **linkPreview** (2) — `get`, `image`
- **markdown** (2) — `readTab`, `saveTab`
- **session** (17) — `tabs.activate`, `tabs.close`, `tabs.closeLifecycle`, `tabs.createTerminal`, `tabs.list`, `tabs.listAll`, `tabs.move`, `tabs.movePaneToNewTab`, `tabs.openFile`, `tabs.reopenClosed`, `tabs.setTabProps`, `tabs.subscribe`, `tabs.subscribeAll`, `tabs.terminalShellChoices`, `tabs.unsubscribe`, `tabs.unsubscribeAll`, `tabs.updatePaneLayout`
- **settings** (4) — `get`, `mutateNativeChatSessionOptions`, `update`, `updatePRBotAuthorOverride`
- **ui** (10) — `get`, `getJiraQuickFilters`, `getJiraSavedFilters`, `mutateJiraSavedFilters`, `mutateOrcaHookTrust`, `recordFeatureInteraction`, `set`, `setCollapsed`, `setJiraQuickFilters`, `setWorkspaceNotificationMuted`
- **window** (6) — `claim`, `destinations`, `focus`, `list`, `moveTabs`, `release`

### 11. Browser integration

- **browser** (134) — `addWordToDictionary`, `back`, `capture.start`, `capture.stop`, `certificate.proceed`, `check`, `clear`, `click`, `clientHost.attach`, `clientHost.commandResult`, `clientHost.commandResultChunk`, `clientHost.fileChannel.abort`, `clientHost.fileChannel.begin`, `clientHost.fileChannel.read`, `clientHost.fileChannel.write`, `clientHost.pageMetadata`, `clientHost.requestResult`, `clientPage.initializationAction`, `clipboardRead`, `clipboardWrite`, `console`, `cookie.delete`, `cookie.get`, `cookie.set`, `dblclick`, `dialogAccept`, `dialogDismiss`, `download`, `downloadCopyStream`, `drag`, `dropFiles`, `eval`, `exec`, `extensionList`, `extensionReload`, `fileChooserAnswer`, `fill`, `find`, `findInPage`, `focus`, `forward`, `fullScreenshot`, `geolocation`, `get`, `goto`, `grab.await`, `grab.cancel`, `grab.captureSelection`, `grab.extractHover`, `grab.navigate`, `grab.pickedPresent`, `grab.setMode`, `grab.viewportBridge`, `grab.watch`, `highlight`, `hover`, `identity.get`, `identity.set`, `intercept.disable`, `intercept.enable`, `intercept.list`, `is`, `keyboardInsertText`, `keypress`, `mouseClick`, `mouseDown`, `mouseMove`, `mouseUp`, `mouseWheel`, `network`, `openUrl`, `pagePromptAnswer`, `pdf`, `profileClearCookies`, `profileClearDefaultCookies`, `profileClearGoogleCookies`, `profileCookieRefreshSource`, `profileCreate`, `profileDelete`, `profileDetectBrowsers`, `profileImportFromBrowser`, `profileImportSitesFromBrowser`, `profileList`, `profileListSourceSites`, `profileRefreshCookies`, `readImage`, `readPrintPdf`, `releaseDownloadCopy`, `releasePrintPdf`, `reload`, `replaceMisspelling`, `saveImage`, `screencast`, `screencast.ack`, `screencast.reclaimForDesktop`, `screencast.unsubscribe`, `screenshot`, `scroll`, `scrollIntoView`, `select`, `selectAll`, `setAudioMuted`, `setCredentials`, `setDevice`, `setHeaders`, `setMedia`, `setOffline`, `setSiteColorScheme`, `setSiteFitWidth`, `siteDisplay`, `snapshot`, `stop`, `stopFindInPage`, `storage.local.clear`, `storage.local.get`, `storage.local.set`, `storage.session.clear`, `storage.session.get`, `storage.session.set`, `tabAnnotations`, `tabClose`, `tabCreate`, `tabCurrent`, `tabList`, `tabProfileClone`, `tabProfileShow`, `tabSetProfile`, `tabShow`, `tabSwitch`, `type`, `upload`, `viewport`, `wait`, `zoom`
- **desktopBrowserBridge** (7) — `attach`, `downloadAbort`, `downloadWrite`, `fileRead`, `result`, `resultChunk`, `setUnroutedStatus`

### 12. Computer, emulator and speech

- **computer** (16) — `capabilities`, `click`, `drag`, `getAppState`, `hotkey`, `launchApp`, `listApps`, `listWindows`, `pasteText`, `performSecondaryAction`, `permissions`, `permissionsStatus`, `pressKey`, `scroll`, `setValue`, `typeText`
- **emulator** (20) — `attach`, `availability`, `ax`, `button`, `checkInput`, `exec`, `gesture`, `kill`, `launch`, `list`, `listDevices`, `listSimulators`, `logcat`, `permissions`, `rotate`, `shutdown`, `syncKeyboardLayout`, `tap`, `type`, `unregisterActive`
- **speech** (11) — `dictation.cancel`, `dictation.chunk`, `dictation.finish`, `dictation.setup`, `dictation.start`, `models.delete`, `models.download`, `models.list`, `openAiKey.clear`, `openAiKey.set`, `openAiKey.status`

## Reproduce

Use a local Orca checkout containing both commits. The JSON inventory includes every assigned method, new and removed names, and Ruca-specific routes excluded from the total. With Ruca history available, `--changes` checks the starting figures against Git and lists the exact routes gained or lost on the same Orca catalog.

```sh
python3 docs/rpc-batches.py ../ref/orca --check
python3 docs/rpc-batches.py ../ref/orca --changes
python3 docs/rpc-batches.py ../ref/orca --html > rpc-report.html
python3 docs/rpc-batches.py ../ref/orca --missing --scope headless --batch 3
python3 docs/rpc-batches.py ../ref/orca > rpc-batches.json
python3 docs/rpc-batches.py ../ref/orca --markdown > docs/rpc-batches.md
```
