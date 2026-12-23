import type {
  AttentionItem,
  ChatMessage,
  DelegatedWorker,
  MissionItem,
  MobileAgent,
  MobileThread,
  PrReviewGuide,
  ProviderQuota,
} from '../types';

export const PARITY_UNIFIED_DIFF = `diff --git a/android/app/src/main/java/dev/opensui/auth/LoginScreen.kt b/android/app/src/main/java/dev/opensui/auth/LoginScreen.kt
index 4b21c8e..9f03a12 100644
--- a/android/app/src/main/java/dev/opensui/auth/LoginScreen.kt
+++ b/android/app/src/main/java/dev/opensui/auth/LoginScreen.kt
@@ -28,16 +28,29 @@ fun LoginScreen(
     val uiState by viewModel.uiState.collectAsStateWithLifecycle()
     val snackbarHostState = remember { SnackbarHostState() }
 
+    LaunchedEffect(uiState.errorBanner) {
+        uiState.errorBanner?.let { message ->
+            snackbarHostState.showSnackbar(message)
+            viewModel.consumeError()
+        }
+    }
+
     Scaffold(
         snackbarHost = { SnackbarHost(snackbarHostState) },
     ) { padding ->
         Column(
             modifier = Modifier
                 .fillMaxSize()
-                .padding(padding)
-                .padding(20.dp),
+                .padding(padding)
+                .imePadding()
+                .padding(horizontal = 24.dp, vertical = 20.dp),
             verticalArrangement = Arrangement.spacedBy(14.dp),
         ) {
+            PairWithQrBanner(
+                enabled = !uiState.isSubmitting,
+                onScanClick = onOpenQrScanner,
+            )
+
             OutlinedTextField(
                 value = uiState.daemonUrl,
                 onValueChange = viewModel::onDaemonUrlChanged,
@@ -45,7 +58,10 @@ fun LoginScreen(
                 singleLine = true,
+                isError = uiState.urlValidationError != null,
+                supportingText = uiState.urlValidationError?.let { { Text(it) } },
             )
             Button(
                 onClick = viewModel::submitPairing,
-                enabled = uiState.daemonUrl.isNotBlank() && !uiState.isSubmitting,
+                enabled = uiState.canSubmit,
                 modifier = Modifier.fillMaxWidth(),
             ) {
diff --git a/android/app/src/main/java/dev/opensui/auth/LoginViewModel.kt b/android/app/src/main/java/dev/opensui/auth/LoginViewModel.kt
index 7a1d204..e81c92a 100644
--- a/android/app/src/main/java/dev/opensui/auth/LoginViewModel.kt
+++ b/android/app/src/main/java/dev/opensui/auth/LoginViewModel.kt
@@ -19,15 +19,28 @@ class LoginViewModel(
     private val _uiState = MutableStateFlow(LoginUiState())
     val uiState: StateFlow<LoginUiState> = _uiState.asStateFlow()
 
     fun onDaemonUrlChanged(raw: String) {
-        _uiState.update { it.copy(daemonUrl = raw.trim()) }
+        val normalized = UrlValidator.normalizeHttp(raw)
+        _uiState.update {
+            it.copy(
+                daemonUrl = raw,
+                urlValidationError = normalized.errorOrNull(),
+                canSubmit = normalized.isSuccess && it.token.isNotBlank() && !it.isSubmitting,
+            )
+        }
     }
 
     fun submitPairing() {
         val current = _uiState.value
-        if (current.isSubmitting) return
+        if (!current.canSubmit || current.isSubmitting) return
+        val targetUrl = UrlValidator.normalizeHttp(current.daemonUrl).getOrElse { err ->
+            _uiState.update { it.copy(errorBanner = err.message) }
+            return
+        }
         viewModelScope.launch {
             _uiState.update { it.copy(isSubmitting = true, errorBanner = null) }
-            val result = tokenVault.pairAndVerify(current.daemonUrl, current.token)
+            val result = tokenVault.pairAndVerify(targetUrl, current.token)
             result.onFailure { err ->
                 _uiState.update { it.copy(isSubmitting = false, errorBanner = err.safeMessage()) }
             }
         }
     }
+
+    fun consumeError() {
+        _uiState.update { it.copy(errorBanner = null) }
+    }
 }`;

export const DEMO_PR_GUIDE_42: PrReviewGuide = {
  id: 'pr-guide-42',
  prNumber: 42,
  repo: 'opensui/mobile-parity',
  title: 'Match iOS QR pairing banner, IME inset & URL guard on Android',
  summary:
    'Brings Android LoginScreen and LoginViewModel to 1:1 parity with iOS pairing flow: adds inline http/https validation, IME padding, snackbar error consumption, and QR quick-pair trigger.',
  additions: 36,
  deletions: 6,
  filesChanged: 2,
  verifiedBy: 'Mizu · Codex + Gradle Unit Tests',
  riskLevel: 'low',
  expectedHeadSha: 'e81c92a4d19f7b03a14c2e5d',
  checklist: [
    'UrlValidator strictly allows only http:// and https:// origins before pairing',
    'Raw bearer tokens are never included in errorBanner or safeMessage()',
    'IME padding keeps the Pair button reachable on compact Android screens',
    'Snackbar errors are consumed once after display to avoid replay on rotation',
    'LoginViewModelTest covers invalid schemes, blank tokens, and double-tap guards',
  ],
  unifiedDiff: PARITY_UNIFIED_DIFF,
};

export const DEMO_AGENTS: MobileAgent[] = [
  {
    id: 'agent-kori',
    name: 'Kori',
    roleTitle: 'Android Parity Lead',
    provider: 'Claude',
    primaryModel: 'claude-sonnet-5-5',
    status: 'WAITING_FOR_CHILDREN',
    pinned: true,
    folder: 'Mobile',
    droplet: {
      primaryColor: '#38BDF8',
      coreColor: '#BAE6FD',
      material: 'aqua_glass',
      shape: 'classic_tear',
      accessory: 'none',
    },
    unreadCount: 2,
    lastActivityLabel: '2m',
    lastMessagePreview: 'PR #42 is ready for your 60-second review.',
  },
  {
    id: 'agent-mizu',
    name: 'Mizu',
    roleTitle: 'Verification Specialist',
    provider: 'Codex',
    primaryModel: 'gpt-5.3-codex',
    status: 'VERIFYING',
    pinned: true,
    folder: 'Quality',
    droplet: {
      primaryColor: '#34D399',
      coreColor: '#A7F3D0',
      material: 'jelly_slime',
      shape: 'chubby_mochi',
      accessory: 'leaf',
    },
    unreadCount: 0,
    lastActivityLabel: '1m',
    lastMessagePreview: 'Running LoginViewModelTest & redaction suite.',
  },
  {
    id: 'agent-sora',
    name: 'Sora',
    roleTitle: 'Cross-Model PR Reviewer',
    provider: 'Gemini',
    primaryModel: 'gemini-2.5-pro',
    status: 'NEEDS_REVIEW',
    pinned: false,
    folder: 'Reviews',
    droplet: {
      primaryColor: '#A78BFA',
      coreColor: '#DDD6FE',
      material: 'plush_felt',
      shape: 'aqua_jellyfish',
      accessory: 'glasses',
    },
    unreadCount: 1,
    lastActivityLabel: '9m',
    lastMessagePreview: 'Flagged one non-blocking UX tweak on empty URL copy.',
  },
  {
    id: 'agent-aqua',
    name: 'Aqua',
    roleTitle: 'iOS Watcher',
    provider: 'Claude',
    primaryModel: 'claude-opus-5-5',
    status: 'IDLE',
    pinned: false,
    folder: 'Mobile',
    droplet: {
      primaryColor: '#FB7185',
      coreColor: '#FECDD3',
      material: 'cyber_mercury',
      accessory: 'none',
    },
    unreadCount: 0,
    lastActivityLabel: '24m',
    lastMessagePreview: 'iOS 18.4 Simulator smoke check is green.',
  },
];

export const DEMO_THREADS: MobileThread[] = [
  {
    id: 'thread-kori-main',
    agentId: 'agent-kori',
    title: 'Android Login Parity (PR #42)',
    isMain: true,
    repoPath: '~/projects/opensui/android',
    worktreeBranch: 'feat/android-login-parity',
    gitHeadSha: 'e81c92a4d19f',
    contextPercent: 46,
    interactionMode: 'default',
    sandboxTierLabel: 'Tier 2 · Worktree Sandbox',
    unifiedDiff: PARITY_UNIFIED_DIFF,
    touchedFiles: [
      'android/app/src/main/java/dev/opensui/auth/LoginScreen.kt',
      'android/app/src/main/java/dev/opensui/auth/LoginViewModel.kt',
      'android/app/src/main/java/dev/opensui/auth/LoginUiState.kt',
      'android/app/src/test/java/dev/opensui/auth/LoginViewModelTest.kt',
    ],
  },
  {
    id: 'thread-mizu-main',
    agentId: 'agent-mizu',
    title: 'Security & Gradle Verification',
    isMain: true,
    repoPath: '~/projects/opensui',
    worktreeBranch: 'verify/hardening-sweep',
    gitHeadSha: '9c41b720e310',
    contextPercent: 34,
    interactionMode: 'default',
    sandboxTierLabel: 'Tier 2 · Read-Mostly Verify',
    unifiedDiff: PARITY_UNIFIED_DIFF,
    touchedFiles: [
      'crates/opensui-vault/src/redaction.rs',
      'android/app/src/test/java/dev/opensui/auth/LoginViewModelTest.kt',
    ],
  },
  {
    id: 'thread-sora-main',
    agentId: 'agent-sora',
    title: 'Cross-Model Audit: PR #42',
    isMain: true,
    repoPath: '~/projects/opensui',
    worktreeBranch: 'review/pr-42-gemini',
    gitHeadSha: 'e81c92a4d19f',
    contextPercent: 28,
    interactionMode: 'plan',
    sandboxTierLabel: 'Tier 1 · Read-Only Audit',
    unifiedDiff: PARITY_UNIFIED_DIFF,
    touchedFiles: [
      'android/app/src/main/java/dev/opensui/auth/LoginScreen.kt',
      'android/app/src/main/java/dev/opensui/auth/LoginViewModel.kt',
    ],
  },
  {
    id: 'thread-aqua-main',
    agentId: 'agent-aqua',
    title: 'iOS Baseline Snapshot Watch',
    isMain: true,
    repoPath: '~/projects/opensui/apps/mobile',
    worktreeBranch: 'main',
    gitHeadSha: '551a0f8cc214',
    contextPercent: 19,
    interactionMode: 'default',
    sandboxTierLabel: 'Tier 1 · Observer',
    touchedFiles: [
      'apps/mobile/src/components/QrPairingModal.tsx',
      'apps/mobile/src/lib/opensuiClient.ts',
    ],
  },
];

export const DEMO_WORKERS_BY_THREAD: Record<string, DelegatedWorker[]> = {
  'thread-kori-main': [
    {
      id: 'worker-codex-1',
      threadId: 'thread-kori-main',
      title: 'Verify LoginViewModel edge cases',
      provider: 'Codex',
      model: 'gpt-5.3-codex',
      role: 'Implementation',
      isolation: 'Worktree',
      targetPaths: [
        'android/app/src/test/java/dev/opensui/auth/LoginViewModelTest.kt',
      ],
      state: 'result_available',
      elapsedLabel: '1m 42s',
      summary:
        'Added 6 unit tests covering javascript:/file: scheme rejection, empty token guard, and snackbar error consumption.',
      verifyCommand: './gradlew :app:testDebugUnitTest --tests "*.LoginViewModelTest"',
    },
    {
      id: 'worker-gemini-1',
      threadId: 'thread-kori-main',
      title: 'Cross-model diff & UX audit',
      provider: 'Gemini',
      model: 'gemini-2.5-pro',
      role: 'Review',
      isolation: 'Shared',
      targetPaths: [
        'android/app/src/main/java/dev/opensui/auth/LoginScreen.kt',
        'android/app/src/main/java/dev/opensui/auth/LoginViewModel.kt',
      ],
      state: 'working',
      elapsedLabel: '48s',
      summary:
        'Comparing Compose spacing tokens and error copy against iOS QrPairingModal.',
      verifyCommand: 'git diff --stat main...feat/android-login-parity',
    },
    {
      id: 'worker-claude-1',
      threadId: 'thread-kori-main',
      title: 'Confirm secret redaction invariants',
      provider: 'Claude',
      model: 'claude-sonnet-5-5',
      role: 'Research',
      isolation: 'Shared',
      targetPaths: [
        'android/app/src/main/java/dev/opensui/auth/LoginViewModel.kt',
      ],
      state: 'result_available',
      elapsedLabel: '31s',
      summary:
        'Verified tokenVault errors map through safeMessage() so raw bearer tokens cannot reach UI state or logs.',
      verifyCommand: 'cargo test -p opensui-vault redaction',
    },
  ],
  'thread-mizu-main': [
    {
      id: 'worker-mizu-1',
      threadId: 'thread-mizu-main',
      title: 'Run redaction regression tests',
      provider: 'Codex',
      model: 'gpt-5.3-codex',
      role: 'Implementation',
      isolation: 'Worktree',
      targetPaths: ['crates/opensui-vault/src/redaction.rs'],
      state: 'working',
      elapsedLabel: '54s',
      summary: 'Executing property tests for bearer and API key scrubbing.',
      verifyCommand: 'cargo test --workspace --no-fail-fast',
    },
  ],
  'thread-sora-main': [
    {
      id: 'worker-sora-1',
      threadId: 'thread-sora-main',
      title: 'Check accessibility contrast & labels',
      provider: 'Gemini',
      model: 'gemini-2.5-pro',
      role: 'Review',
      isolation: 'Shared',
      targetPaths: ['android/app/src/main/java/dev/opensui/auth/LoginScreen.kt'],
      state: 'result_available',
      elapsedLabel: '22s',
      summary: 'All touch targets exceed 48dp and supportingText stays legible in dark theme.',
    },
  ],
  'thread-aqua-main': [],
};

export const DEMO_MESSAGES_BY_THREAD: Record<string, ChatMessage[]> = {
  'thread-kori-main': [
    {
      id: 'msg-k-1',
      threadId: 'thread-kori-main',
      sender: 'user',
      senderName: 'You',
      createdAtLabel: '10:14',
      content: 'Align Android LoginScreen and ViewModel with our iOS QR pairing flow and open a PR guide.',
    },
    {
      id: 'msg-k-2',
      threadId: 'thread-kori-main',
      sender: 'agent',
      senderName: 'Kori',
      accentColor: '#38BDF8',
      createdAtLabel: '10:16',
      content:
        'Patched LoginScreen.kt and LoginViewModel.kt in an isolated worktree. Added IME padding, inline http/https validation, and single-shot snackbar consumption.',
      toolSummary: 'Edited 2 Kotlin files · +36 / -6',
    },
    {
      id: 'msg-k-3',
      threadId: 'thread-kori-main',
      sender: 'system',
      senderName: 'System',
      createdAtLabel: '10:18',
      content: 'Delegated 3 subagents (Codex, Gemini, Claude) for test verification and cross-model review.',
    },
    {
      id: 'msg-k-4',
      threadId: 'thread-kori-main',
      sender: 'agent',
      senderName: 'Kori',
      accentColor: '#38BDF8',
      createdAtLabel: '10:21',
      content:
        'Codex unit tests and Claude redaction check are green. Gemini is wrapping up a quick UX pass. PR #42 is ready whenever you want a 60-second review.',
      prGuide: DEMO_PR_GUIDE_42,
    },
  ],
  'thread-mizu-main': [
    {
      id: 'msg-m-1',
      threadId: 'thread-mizu-main',
      sender: 'agent',
      senderName: 'Mizu',
      accentColor: '#34D399',
      createdAtLabel: '09:58',
      content:
        'Running the hardening sweep across opensui-vault and Android auth tests. No secret leaks detected so far.',
      toolSummary: 'verify: 142 passed, 0 failed',
    },
  ],
  'thread-sora-main': [
    {
      id: 'msg-s-1',
      threadId: 'thread-sora-main',
      sender: 'agent',
      senderName: 'Sora',
      accentColor: '#A78BFA',
      createdAtLabel: '10:12',
      content:
        'Reviewed PR #42 from a fresh Gemini context. URL validation and error handling are clean; one optional polish note on placeholder copy.',
      prGuide: DEMO_PR_GUIDE_42,
    },
  ],
  'thread-aqua-main': [
    {
      id: 'msg-a-1',
      threadId: 'thread-aqua-main',
      sender: 'agent',
      senderName: 'Aqua',
      accentColor: '#FB7185',
      createdAtLabel: '09:40',
      content: 'iOS baseline is quiet and green. Watching for any pairing protocol changes.',
    },
  ],
};

export const DEMO_ATTENTION: AttentionItem[] = [
  {
    id: 'attn-pr-42',
    kind: 'PR_REVIEW',
    agentId: 'agent-kori',
    agentName: 'Kori',
    threadId: 'thread-kori-main',
    title: 'Review PR #42: Android Login Parity',
    summary:
      'Low-risk 2-file change (+36 / -6) matching iOS QR pairing banner, IME padding, and strict http/https URL guard.',
    createdAtLabel: '2m ago',
    resolved: false,
    prGuide: DEMO_PR_GUIDE_42,
  },
  {
    id: 'attn-cmd-1',
    kind: 'COMMAND_APPROVAL',
    agentId: 'agent-mizu',
    agentName: 'Mizu',
    threadId: 'thread-mizu-main',
    title: 'Run Gradle LoginViewModel test suite',
    summary:
      'Execute unit tests inside the isolated worktree sandbox to confirm PR #42 parity checks before merge.',
    createdAtLabel: '4m ago',
    resolved: false,
    commandPreview: './gradlew :app:testDebugUnitTest --tests "*.LoginViewModelTest" --no-daemon',
  },
  {
    id: 'attn-pair-1',
    kind: 'DEVICE_PAIRING',
    agentId: 'agent-aqua',
    agentName: 'Aqua',
    threadId: 'thread-aqua-main',
    title: 'Confirm Studio Mac pairing code',
    summary:
      'Verify this short authentication string matches the OpenSUI desktop daemon prompt before issuing a mobile bearer token.',
    createdAtLabel: '7m ago',
    resolved: false,
    sasCode: '4829-1904',
  },
  {
    id: 'attn-secret-1',
    kind: 'SECRET_REQUIRED',
    agentId: 'agent-sora',
    agentName: 'Sora',
    threadId: 'thread-sora-main',
    title: 'Provide vault secret: GITHUB_REVIEW_TOKEN',
    summary:
      'Needed transiently by opensui-vault to post the approved PR #42 review summary. Never persisted in chat or logs.',
    createdAtLabel: '11m ago',
    resolved: false,
  },
];

export const DEMO_MISSIONS: MissionItem[] = [
  {
    id: 'mission-parity',
    title: 'iOS ➔ Android Parity Sync',
    kind: 'Cross-Platform Mission',
    status: 'running',
    progressPercent: 72,
    completedSteps: 13,
    totalSteps: 18,
    leadAgentName: 'Kori',
    leadColor: '#38BDF8',
    activeLayer: 'Layer 3',
    verificationSummary: 'Login & QR pairing complete · Inspector sheet next',
  },
  {
    id: 'mission-security',
    title: 'Security Hardening Sweep',
    kind: 'Vault & Auth Audit',
    status: 'needs_review',
    progressPercent: 90,
    completedSteps: 9,
    totalSteps: 10,
    leadAgentName: 'Mizu',
    leadColor: '#34D399',
    activeLayer: 'Layer 1',
    verificationSummary: 'Redaction & URL guards passing · Final approval pending',
  },
];

export const DEMO_QUOTAS: ProviderQuota[] = [
  {
    id: 'quota-claude',
    provider: 'Claude',
    accountLabel: 'Team Max · Main',
    usedPercent: 48,
    humanReservePercent: 20,
    resetLabel: 'Resets in 3h 14m',
    burnRateLabel: '6.2% / hr',
    todayCostUsd: 4.82,
    color: '#38BDF8',
  },
  {
    id: 'quota-codex',
    provider: 'Codex',
    accountLabel: 'Pro Verify Pool',
    usedPercent: 61,
    humanReservePercent: 20,
    resetLabel: 'Resets in 1h 48m',
    burnRateLabel: '9.4% / hr',
    todayCostUsd: 3.15,
    color: '#34D399',
  },
  {
    id: 'quota-gemini',
    provider: 'Gemini',
    accountLabel: 'Audit Seat · Flash/Pro',
    usedPercent: 27,
    humanReservePercent: 20,
    resetLabel: 'Resets in 5h 02m',
    burnRateLabel: '3.1% / hr',
    todayCostUsd: 1.09,
    color: '#A78BFA',
  },
];
