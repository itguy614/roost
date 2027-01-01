# Milestone 6.1 — Isolated native login-registration contract and test preparation

**Status (2026-12-31):** The contract corrections in Issue #7 are authoritative for the feature-gated guarded sequencing core under review. The core exercises durable file ordering and mock effects only. `SMAppService.register()`/`unregister()` calls, session lifecycle effects, CLI routes and fixture cleanup remain unavailable. Independent source/context/test review and explicit owner authorization are required before the first native operation.

**Baseline:** PR #46 is merged at `0e5654e0dfc565e4c78b95f0c3b9d10c13daedad`. Its disposable service controller, maintenance/executor fences, operation records, ownership checks, read-only reconciliation, and login-mutation refusal are the implementation baseline.

## Accepted implementation correction — guarded registration sequencing

The feature-gated sequencing core persists the existing login-state operation before calling its injected registration effect, releases the short maintenance lease before that effect, retains the operation-executor fence, observes only after a completed call, and leaves timeout or ambiguous outcomes pending for read-only reconciliation. Tests use the existing durable state and maintenance lock. The effect boundary has no service-start method, and no production or CLI adapter is exposed. The existing public disposable login mutation methods continue to return the hard-disabled error.

Keep these operation distinctions explicit in future work:

- A registered-but-stopped daemon cannot use session bootstrap as a Start fallback. A separately guarded exact registered-service start is outside this slice.
- Enabling login is never combined with stopping a running session daemon. The user must deliberately Stop Now, confirm cleanup, then issue a separate Enable request.
- Stop Now preserves enabled registration and intent, gracefully stops the exact daemon and owned services, and does not immediately relaunch. Do not assume `bootout` preserves registration.
- Disable Login persists disabled intent and its operation before cleanup, gracefully stops and verifies custody when running, then unregisters once. Unregistration must not substitute for graceful cleanup.
- Uninstall never performs Stop, Disable Login, or Unregister implicitly. Its pure plan directs the operator to Stop Now first for running services, or Disable Login first for enabled/approval-required registration. It then requires already-confirmed stopped custody, explicit durable `disabled` or `never_requested` intent, no registration and no pending operation before removing only verified application files and preserving user data. The current observation-only planner cannot establish the durable operation precondition and refuses Uninstall pending a richer authoritative status read.
- A `NotRegistered` platform observation alone is not proof that Disable Login is complete. The pure planner returns reconciliation-required rather than a successful no-op. The current planner permits first registration/session bootstrap only when durable intent is explicitly `never_requested`; `enabled`, `disabled`, or unavailable intent cannot establish absence of an active operation with the current snapshot and therefore fails closed. A denied, revoked, or uncertain Enable must be reconciled before any session fallback.
- No automatic retries, replacement operation IDs, or effects are allowed when identity or outcome is ambiguous.

The first physical test, if separately authorized after review, is one deliberate exact registration on a new unique pinned fixture with a fresh read-only preflight. Do not use or clean up either preserved PR #49 fixture. No native Start, Stop Now, Disable Login, Uninstall, sudo, unrelated login-item inspection, or personal logout/login is part of that first test.

## Goal and boundaries

Prepare a separately reviewable native registration slice for the integrated Roost application. The final product remains one version-matched `Roost.app` containing the GUI, daemon, CLI, and notification helper. The daemon remains independent of GUI lifetime. This work does not add a separate daemon installer, require Terminal for normal product use, use root privileges, change project worker/scheduler intent, or enable automatic crash recovery. GUI login is a separate preference and is not part of daemon-login consent.

This guarded sequencing slice may add and test private durable state transitions with injected effects, but it must not call registration or unregistration mutation APIs. A later implementation must keep the existing hard refusal intact until independent review accepts the exact source and disposable test context.

## Recommended state contract

Persist requested user intent independently from platform observation and process state. Do not infer consent from `SMAppService.status`, launchd presence, daemon presence, or project desired state.

| Dimension | Proposed values | Meaning |
|---|---|---|
| Durable daemon-login intent | `never_requested`, `enabled`, `disabled` | User preference. `enabled` is written only after deliberate consent is captured in the operation record. `disabled` is a deliberate preference, not merely an absent job. |
| Registration operation | `none`, `enable_in_flight`, `disable_in_flight`, `uncertain`, `terminal` | Durable operation UUID and last committed phase. Only in-flight/uncertain work blocks a later deliberate mutation; a terminal registration awaiting OS approval does not hold an executor or permanently prevent Disable Login. |
| Service Management observation | `not_registered`, `enabled`, `requires_approval`, `not_found`, `unavailable`, `unknown` | Fresh platform observation, with observation time and typed error category. |
| Approval interpretation | `not_applicable`, `awaiting_approval`, `revoked_or_reapproval_required`, `denied`, `unknown` | Derived only when the platform result and durable prior operation make the distinction supportable. Never guess from `not_registered` alone. |
| Exact service/process observation | `absent`, `registered_not_running`, `running_verified`, `mismatch`, `unknown` | Exact launchd label, executable, process start identity, daemon owner record, singleton/guardian custody, and IPC identity are checked independently. |

Apple describes `.requiresApproval` as a registered service requiring user action; it can represent initial approval or revoked approval. The API status alone cannot distinguish those cases. Therefore use prior durable consent and operation history to label the situation, and use `unknown` where evidence is insufficient. Once status and exact job/process observations definitively reconcile a completed register request to `.requiresApproval`, mark that operation terminal with `awaiting_approval` or `revoked_or_reapproval_required`. It is not an in-flight native call and does not hold the executor. A user can later choose Disable Login from this terminal state, subject to exact descriptor and stopped-custody checks. If the original native effect itself remains uncertain, do not issue another mutation. `.enabled` means the service is registered/eligible; it is not proof that the daemon process is currently running. Keep raw platform errors and private paths out of user-visible state and logs; map them to a bounded typed error category.

Recommend one versioned, atomically replaced private `login_state.json` snapshot containing durable requested intent, the active operation UUID/action/phase (if any), last terminal operation summary, consent provenance, pinned app/service identity, and latest typed observation. This makes desired intent and operation phase one crash-consistent authority rather than two independently authoritative files. A status view is derived from this record plus fresh native observations. Persist the operation UUID, explicit consent, requested transition, source app identity, phase, and typed last observation before the first native effect. Never overwrite established user intent with an observation such as `.notFound`, `.requiresApproval`, or temporary unavailability. A denial or revocation remains visible while requested intent is retained for deliberate user resolution. Schema migration must preserve current state and fail closed if intent cannot be interpreted. Existing registration provenance alone must not be treated as an intent preference; only installer-owned, valid `never_requested` provenance can support first-registration eligibility.

The existing `RegistrationProvenance` record is useful operation evidence but is not by itself a durable desired-preference model. Do not reinterpret observed registration as preference or silently migrate old `Unknown`/`NotFound` observations to `never_requested`.

The atomic `login_state.json` snapshot is authoritative. Legacy registration and service-operation records are compatibility mirrors and must be validated as a complete set under the maintenance lease. Existing session-start and uninstall admission is limited to exact installer-owned `never_requested` provenance. Any non-never intent, pending phase, missing snapshot, or mirror disagreement fails closed; terminal denial cannot authorize session fallback or destructive removal. LoginAgent startup requires the exact active Enable handoff or a fully matching terminal Enabled record.

## Enable and session-to-login transition

Recommended initial contract: enabling login is a deliberate, serialized transition that requires a verified stopped daemon and confirmed worker, scheduler, guardian, singleton-lock, IPC, and exact launchd-job cleanup. Require the exact pinned installed app, bundle/service descriptor, code identity, unique expected label, private maintenance lease, operation-executor fence, and fresh cross-process observations. Keep each native effect bounded by the existing native-call deadline and persist its phase before invoking it.

When the session-only daemon is active, show an explicit sequence: **Stop Now**, verify cleanup, then **Enable daemon at login**. Stop Now preserves the current login preference and project desired configuration. Enabling login does not modify project desired state or start workers/schedulers as a controller side effect. The platform may start the registered LaunchAgent as a consequence of registration; this must be observed as a normal daemon start, with existing daemon policy and project intent authoritative. Do not permit overlapping session and registered service authorities. The handoff can interrupt service; no seamless transition is promised.

This recommendation entails a possible service interruption during the transition. If approval is pending, denied, revoked, unavailable, or uncertain, leave the daemon stopped, preserve project desired state and durable preference/operation evidence, and report a recoverable state. Never start a session daemon as a workaround. Do not automatically retry `register()` after a timeout, denial, or uncertain response. First perform read-only reconciliation; another attempt requires a fresh explicit user action and a terminally reconciled prior operation.

### Registered daemon startup authority

The session-only PR #46 path is authorized by its exact UUID-bearing controller launch. A normal LaunchAgent start is different: launchd cannot supply a new controller-generated UUID at every later login, and no per-login UUID argv should be invented. Admission before database initialization, migration, socket/IPC publication, or worker startup must instead use all of the following:

1. The daemon is the exact pinned executable in the expected app bundle, with the expected signed-code identity/designated requirement and service descriptor.
2. Native launch context matches the current user's exact registered job: expected `gui/<uid>/<label>`, exact program and arguments, launchd parent context, and the job's reported PID equals this process's fresh PID/start identity. `--startup-source login-agent` alone is not proof.
3. The one atomic login-state snapshot says intent is enabled and either (a) an exact `EnableLogin` operation is in `RegistrationRequested` for the initial registration handoff, or (b) a prior enable operation was terminally reconciled as enabled for a later login. There is no pending disable, uncertain operation, incompatible state, or conflicting owner/session service.
4. The daemon acquires the existing maintenance fence, validates the exact install pin and native observations, then acquires its singleton lock and publishes its owner record before any database/worker/IPC effects. Unknown or inconsistent state rejects startup before service effects.

For later approved logins, durable enabled intent and exact registered launchd/code/process identity authorize startup; the old enable operation UUID is provenance, not a fresh per-login request. A pending disable, revoked/approval-required state on a new launch, missing service, unknown approval, or conflicting session/owner blocks startup. If a daemon is already running and exact custody matches when approval becomes revoked, do not infer that it stopped; normal graceful stop/reconciliation rules still apply.

The initial registration handoff uses an atomic phase plus native launch context, not an invented launch UUID. A startup concurrent with a definitive `.requiresApproval` result is rejected. A registration that starts the daemon must be correlated to the exact LaunchAgent PID/program and enable operation before the controller reports success.

### Lock and controller handoff

Keep the lock order and hold times explicit. A service controller acquires the cross-process operation-executor fence first, takes the maintenance lease only for short validation/state transitions, then releases the maintenance lease before `SMAppService` calls, launchd effects, daemon startup waits, or graceful shutdown waits. The daemon never acquires the executor lock: it takes the maintenance lease, authorizes startup from the atomic state/native context, takes the singleton lock, and publishes the owner. Thus the controller may retain executor ownership while a newly launched daemon obtains maintenance; the controller must not wait for daemon publication while holding maintenance. It may reacquire maintenance after publication for final reconciliation. Document and test this lock order across enable, stop and disable so neither side waits while holding the lock the other needs.

If the controller times out, is quit, or loses its reply after a native call begins, the atomic state keeps the original UUID and in-flight/uncertain phase. Executor release does not authorize a replacement operation: every later mutation first checks the durable active operation and returns reconciliation-required. A read-only reconciler compares native registration, exact launchd job, daemon owner/process/IPC, and the original phase, then atomically records a terminal observation only when conclusive. A snapshot alone never replays a native call. If the original effect may still be in flight or the observations disagree, retain evidence and block.

## Stop Now, Disable Login, GUI Quit, and teardown

- **Stop Now** means gracefully stop the exact daemon service and daemon-owned workers/schedulers with existing custody checks. It preserves `enabled` login intent and Service Management registration. It must prevent an immediate same-session relaunch while retaining a usable registered service for a later login or exact registered-service start. Prefer the daemon's existing graceful shutdown/cleanup protocol and a LaunchAgent without automatic `KeepAlive`. Do not assume that `bootout` preserves registration or that `kickstart`, `kill`, force, restart, or re-register flags are safe substitutes. The native test must establish the supported stop mechanism. If a mechanism cannot both gracefully stop the exact daemon and preserve registration, return blocked and do not claim Stop Now succeeded. Stop Now never matches by process name or PID alone.
- **Disable Login** first atomically persists deliberate disabled intent and the exact disable operation before any irreversible effect, so a new startup cannot bypass the request. It then gracefully stops the exact matched daemon and owned descendants, confirms guardian/worker/scheduler cleanup and process custody release, and only then calls one exact unregister. Show the requested disabled intent separately from actual registration and process observations until terminal reconciliation. Apple documents unregister may terminate a running LaunchAgent, so it must not substitute for graceful cleanup. Project desired configuration remains intact.
- **GUI Quit** releases all desktop subscriptions and GUI-owned resources. It does not stop the daemon, alter workers/schedulers, unregister the LaunchAgent, or stop the independent notification helper.
- **Uninstall** remains blocked until exact service registration is disabled or never requested, exact daemon/job/guardian custody is absent, helper shutdown is independently verified, and the pinned app identity is revalidated. Preserve user data and uncertain evidence.

An exact running daemon with `.requiresApproval`/revoked status still needs graceful shutdown; approval state does not prove it is stopped. Unknown registration does not authorize manipulating an unmatched process. If exact ownership/custody cannot be established, preserve the operation and artifacts and refuse the action. If Disable Login is pending and unregister fails, the durable disabled intent prevents another daemon start, while UI continues to report actual registration until exact reconciliation. Do not call unregister when descriptor identity is invalid. Do not use session bootstrap as a substitute for native registration state. Any ambiguous result is a persistent reconciliation state, not success.

| Starting observation | Stop Now | Disable Login |
|---|---|---|
| Enabled intent, exact registered job and exact daemon running | Graceful daemon-owned shutdown; preserve intent/registration; verify no same-session restart and later registered start behavior. | Atomically persist disabled intent/operation, graceful shutdown and cleanup, then one unregister. |
| Enabled intent, exact registered job, daemon stopped | Preserve enabled intent/registration; no process mutation. A later start must use only the exact registered service. | Persist disabled intent, unregister once after exact descriptor/custody validation. |
| Terminal `requiresApproval`, exact daemon absent | Preserve observed approval-needed state; do not re-register automatically. | Disable remains available with explicit consent and exact stopped-custody/descriptor checks; unregister once. |
| `requiresApproval` or unknown while an exact daemon may be running | Reconcile exact process/job first; gracefully stop only if exact ownership is proven. Otherwise blocked. | Same custody rule; never infer stopped from approval state. |
| Mismatched, missing/invalid descriptor, unknown custody, or active uncertain operation | Refuse; retain evidence and require read-only reconciliation. | Refuse; no native call and no replacement operation. |

For first registration, neither `.notRegistered` nor `.notFound` alone proves eligibility. A fresh `.notFound` may be treated as first-registration absence only when the exact embedded descriptor is independently validated and installer-owned durable `never_requested` provenance exists, with no matching job or process. Missing provenance, malformed/inaccessible descriptor, and unknown status block registration. `.notRegistered` also requires the exact descriptor/provenance/custody checks; the status alone is insufficient. If the API returns already-registered or denied, retain a typed result and reconcile; do not retry. An abandoned in-app consent prompt creates no operation. If macOS approval is pending, the user must approve in System Settings; do not call register again automatically. Revoked approval also requires explicit user action in System Settings before future starts. A later user Disable action may unregister from a terminal, exact, stopped approval-required state.

## Native operation and recovery rules

Reuse PR #46's cross-process maintenance lock, executor fence, exact app/service identity, durable UUID and ordered phases. Reobserve identity and custody under the lease before each irreversible phase. Keep status inspection read-only and safe while a mutation runs. Bound outstanding native invocations and child processes; return explicit busy/timeout/uncertain outcomes without launching duplicate effects.

Before `register()` or `unregister()`, commit the original operation UUID, action, consent bit, app/descriptor fingerprint, phase, and evidence needed to reconcile. On response loss, do not issue a replacement UUID or replay the API call. Reconcile read-only from Service Management status, exact launchd job/program, daemon owner record, process start/executable identity, singleton and guardian leases, and typed IPC identity. Preserve the exact operation and evidence if any view disagrees. Only a fresh explicit user action after definitive reconciliation can begin a new operation.

Keep the standalone notification helper independent. Its status must not claim that macOS visibly presented a notification, and GUI Quit must not stop it. Do not add helper registration or identity changes in this slice.

## CLI and compatibility

The eventual CLI and GUI should use the same daemon-owned preference and service operation contracts; direct CLI calls into `SMAppService` from a checkout are prohibited. A bundled CLI may request a controller operation only from the exact verified app identity and through the same lock/phase record. Older daemon/CLI capability absence must produce an explicit unsupported/upgrade-required result; it must not fall back to unguarded native mutation.

Suggested eventual read surface is a service status operation that returns requested intent, registration observation, exact process observation, freshness, and pending operation state independently. Suggested enable/disable names and wire shapes are intentionally not fixed in this proposal; define them only with the later typed contract and CLI parity review. No IPC, CLI, or native mutation entry point is enabled by this document.

## Scoped native test context in the owner's current account

The owner selected the existing logged-in account; no separate user or VM is required for preparation. The account is reported to be in the `admin` group. Group membership is recorded as context and is not treated as equivalent to executing elevated. The preflight must refuse root, mismatched real/effective UID, setuid/setgid execution, and mismatched UID/home/session. It must run as the ordinary logged-in process with no `sudo`, credential access, unrelated-account inspection, or broad machine discovery.

The shared user LaunchAgent and Service Management domain raises the impact of mistakes. Mitigations are a uniquely generated disposable bundle identifier, exact service label and descriptor, private state root, exact manifest/app/CLI/daemon/helper pins, no mutation route in this slice, and queries limited to that one fixture identity. The preflight must report whether its exact test label, state, process custody, daemon owner, IPC endpoint, and operation state are clear; it must not inspect or modify the fixed production label or other login items. A result saying observations are clear is descriptive, not authorization. If exact separation cannot be demonstrated, the test stays blocked and the fixture is preserved.

Before any later native mutation test, a scoped read-only preflight should record and validate: exact real/effective UID and account home; elevation status; current GUI session and user LaunchAgent domain; supported macOS version; disposable app path, bundle identifier and code identity; exact bundled daemon, CLI, notification helper and service descriptor; unique label; private state directory ownership/mode; current Service Management result for that exact label; exact launchd job/program/PID; daemon owner/lock/IPC and process-custody observations for the fixture; and absence of a conflicting exact test identity. Capture a redacted before snapshot for the fixture state, DB and any present sidecars, plus the exact service label result. Compare it after each authorized case. The preflight must fail closed on any identity mismatch or unavailable observation. Environment variables, unique labels, and temporary paths alone are not proof of isolation. Do not edit OS policy, access credentials, query unrelated accounts, or change existing personal login settings. Retain fixtures after uncertain failures.

The disposable CLI preflight is intentionally read-only and feature-gated:

```text
roost service disposable login-preflight <bundle> <state> \
  --expected-uid <reviewed-uid> --expected-home <reviewed-home>
```

It first compares the process real/effective UID, elevation state and native passwd home to the exact supplied review values, reports the account's authoritative `admin` membership separately, and requires the current user's `gui/<uid>` launchd domain. Those checks run before bundle inspection or service queries. Only then does it verify the pinned disposable bundle/CLI and read the exact test service's Service Management, launchd, daemon owner/lock, IPC, existing operation, and process-custody observations. The flags are comparison values, not an isolation token. The result's `observations_clear_for_first_test` field describes read-only observations only; it grants no mutation authorization. The command has no register, unregister, bootstrap, bootout, kickstart, or lifecycle behavior. Its native invocation remains pending an exact disposable fixture build and review; do not use it to inspect the fixed production service or unrelated login items.

### Planned matrix after separate approval

| Scenario | Expected assertion |
|---|---|
| Fresh explicit enable consent | One operation UUID; requested intent and phase durable before effect; exact service identity observed; no duplicate session authority. |
| Consent abandoned, denied, or approval pending | Abandoned app prompt writes no operation; OS denial/pending has typed terminal observation when conclusive; no bootstrap or automatic retry; project state preserved. |
| First `not_found`, malformed/inaccessible service, or missing provenance | No first registration unless valid descriptor and installer-owned `never_requested` provenance prove eligibility. |
| Prior enabled registration becomes revoked | Exact previous consent remains in history; terminal approval-needed state is distinct from an uncertain operation; System Settings action is required, no auto-register. |
| Duplicate enable/disable requests | Active/uncertain UUID blocks another effect; terminal awaiting-approval permits deliberate Disable only after exact stopped-custody verification. |
| Enabled but daemon stopped | Only exact approved registered job may start; verify launchd PID/program, code identity, daemon owner, singleton, IPC and instance; never session bootstrap. |
| Stop Now versus Disable Login | Stop Now leaves intent/registration enabled, gracefully stops and prevents same-session relaunch, then verifies later registered start. Disable persists disabled intent first, gracefully cleans up, then calls unregister once. |
| Native API timeout, denial, controller interruption, or GUI quit | Original UUID/state remains; no replay; read-only reconciliation; startup cannot bypass pending disable; GUI quit itself changes no service state. |
| Registration-triggered daemon startup | Controller holds executor but not maintenance while waiting; daemon authorizes from atomic state and exact launchd context, obtains maintenance and singleton, then publishes owner; no lock inversion. |
| Ordinary-session compatibility and forged source | Existing unpinned development behavior remains covered. For a pinned integrated install, Unknown/manual CLI startup or a hand-passed `--startup-source login-agent` without launchd parent/job/PID/code proof is rejected before database, IPC, or worker effects. |
| GUI/CLI contention or controller crash | Shared executor plus atomic operation state prevents overlap; lock release does not erase pending effect; no replacement operation from a snapshot. |
| Subsequent login/logout cycle | No per-login UUID is passed; exact approved LaunchAgent and durable enabled intent authorize the later login, with daemon desired state still authoritative. |
| Teardown | Only exact test job/app removed after verified cleanup; helper and external user data preserved; no unrelated login item changes. |

Pure state-machine tests for every state/transition, stale operation, unknown native result, atomic intent/operation persistence, duplicate request, and startup authorization are appropriate before native test authorization. A non-mutating fixture preflight may validate only its own explicit test identity and read platform state. Native consent, register/unregister, kickstart, and logout/login tests must not run until the exact isolated context, contract, and test authorization are independently accepted. Keep existing hard-disabled CLI refusals in place throughout proposal review.

## Risks, unresolved decisions, and recommendation

1. **Same-account fixture separation is not yet demonstrated.** Recommendation: continue with the owner-selected account only through exact-identity preflight. Record the UID/home/GUI context and admin membership without privilege escalation; use a unique fixture identity/label/state and preserve all existing login settings. Defer any native mutation if exact separation or safe cleanup cannot be proved.
2. **Registered-but-stopped control mechanism needs native confirmation.** Recommendation: only control the exact approved registered job; if it cannot be safely started/stopped while preserving registration, return blocked/reconciliation-required and do not bootstrap a session service.
3. **Enable transition interruption is deliberate.** Recommendation: require Stop Now and verified cleanup before registration, with a clear warning that registration may start the daemon and approval failure can leave it stopped. No seamless authority handoff is promised.
4. **Startup authority spans registration and future logins.** Recommendation: one atomic durable intent/operation snapshot and exact native launch context. Do not rely on a per-login UUID, argv flag, registration status alone, or a successful prior registration when the current job/process identity is mismatched.
5. **Service Management observations are not lifecycle truth.** Recommendation: expose user intent, registration, launchd, daemon/IPC, and custody as separate fields and fail closed on disagreement.

These are contract recommendations for independent review. No architectural expansion, production control, automatic restart policy, or resource-budget change is proposed.

## Verification boundaries and release tracking

This proposal-only change does not claim native login mutation, consent, denial/revocation, logout/login, production code identity, public signing/notarization, Intel, macOS 13, sleep/wake, or release verification. No test or assertion is changed here.

PR #46's one-time merge exception applies only to that exact PR and the baseline-reproduced SQLite-busy alert contention test. The Issue #7 reliability gate remains open and mandatory for release. Keep Issues #6/#7/#11 and all existing resource, accessibility, interaction, platform, distribution, and Milestone 6 release gates open. The accepted finite daemon crash-recovery policy remains deferred to its own slice.

## Non-mutating preparation implementation

The current follow-up adds a pure login state model for explicit intent, active operation UUID/phase, terminal registration outcomes, immutable app/descriptor identity pins, and independent native observations. `login_state.json` stores intent and operation state in one private atomic snapshot with compare-by-revision writes; the persistence boundary rejects forged or illegal successors. Reconciliation requires explicit returned/no-longer-in-flight evidence and fresh consistent exact identity/custody/approval observations. The retained pre-effect observation is validated in every active phase, including EffectRequested and OutcomeUncertain, and must be newer than predecessor terminal evidence. A read-only post-approval observation preserves the original consent UUID and does not re-register. Service Management and CLI register/unregister calls remain hard-disabled.

The feature-gated preflight validates the current account before bundle inspection or service queries, distinguishes admin membership from root/elevated execution, and uses a read-only SQLite connection only for rollback-journal databases with no journal/WAL sidecars. Unsupported WAL or recovery state fails closed without sidecar creation.

The version-matched ad-hoc fixture was prepared by the prepare-only mode of `scripts/m6-disposable-service-check.sh` at source revision `712cea206bfc52196a9ed2c15628f7202115018d`. The option rejects values other than `0`/`1`; prepare-only also refuses `M6_SERVICE_TEST_SKIP_BUILD=1`. Its unique app ID is `dev.roost.m6.disposable.0da0a28c-528f-407e-8733-03973300e0db`, helper ID is `dev.roost.m6.disposable.notifications.0da0a28c-528f-407e-8733-03973300e0db`, service label is `dev.roost.m6.disposable.0da0a28c-528f-407e-8733-03973300e0db.daemon`, and manifest fingerprint is `64d5c79edd2fc886a0d4bb52f17d1bb3baf025f099e93fded4788c612c9d61be`. It was prepared in the existing current account (real/effective UID 501/501, GID 20/20; admin membership recorded separately) on arm64 macOS 26.6.2. The app, CLI, daemon, and helper are ad-hoc signed; exact code identity hashes, descriptor hash, install pin, expected-home argument, temporary paths, and private state snapshot are preserved in a mode-0600 owner-local evidence file rather than committed as machine-local paths.

Preparation used only a private temporary root and exact disposable IDs. The installer required the newly generated label to be absent before pinning the fixture. It did not start the daemon, register/unregister a service, inspect other login items, access production state, or alter any personal login preference. The later single preflight invocation is recorded below; it returned before native status observations, so it did not establish that the exact label or custody was clear.

An approval-revoked observation is not evidence that a previously launched daemon has stopped. Disable Login may persist disabled intent and proceed to graceful stop only when the exact running job/process identity and process custody agree. An awaiting-approval observation with contradictory running-process data is rejected. Revoked approval never authorizes a new login launch.

Verification on branch `m6/login-preflight-state`:

- `cargo fmt --all --check` and `git diff --check` passed.
- `cargo test --locked --workspace --features roost-cli/m6-disposable-controller -- --test-threads=4` passed: 220 tests passed, 2 ignored (including the existing optimized benchmarks), with no failures. This run includes the active-phase decoding/startup and revoked-approval disable regressions.
- `cargo clippy --locked --workspace --all-targets --features roost-cli/m6-disposable-controller -- -D warnings` passed.
- At the time of the PR #48 merge, the non-mutating native preflight had not run because the disposable fixture was not yet prepared. The later exact fixture and scoped preflight status are recorded below; this historical PR #48 verification is not presented as evidence for the fixture preflight.
- Login registration, unregistration, kickstart, and logout/login behavior remain unimplemented and disabled. This branch verifies state and read-only preparation only.

## Disposable fixture preparation for independent context review

The new `M6_LOGIN_PREFLIGHT_PREPARE_ONLY=1 scripts/m6-disposable-service-check.sh` mode passed `bash -n` and completed a real optimized macOS fixture build from commit `712cea206bfc52196a9ed2c15628f7202115018d`. It builds the Tauri app, release CLI/daemon with `m6-disposable-controller`, and Swift notification helper; creates a private temporary source/state/install tree; assigns unique app/helper IDs and one exact LaunchAgent label; ad-hoc signs and verifies nested code; and calls only the existing exact-pinned disposable `install` operation. It exits before starting the daemon or calling Service Management register/unregister, launchctl bootstrap/bootout/kickstart, or lifecycle start/stop. The installer checks only that the generated exact test label is absent before it pins the app/state.

The prepared app ID is `dev.roost.m6.disposable.0da0a28c-528f-407e-8733-03973300e0db`; helper ID is `dev.roost.m6.disposable.notifications.0da0a28c-528f-407e-8733-03973300e0db`; service label is `dev.roost.m6.disposable.0da0a28c-528f-407e-8733-03973300e0db.daemon`; manifest fingerprint is `64d5c79edd2fc886a0d4bb52f17d1bb3baf025f099e93fded4788c612c9d61be`. The state directory is mode `0700`, owned by UID 501, with private `0600` files; its entry names and SHA-256 values, install pin fields, descriptor hash, ad-hoc CDHashes, current-account context, exact preflight command, and cleanup plan are in the mode-`0600` local evidence file. Immediately before the invocation, real/effective UID/GID were still 501/501 and 20/20, no `SUDO_*` variables were present, canonical home matched, `issetugid()` returned false, and all fixture directory, manifest, descriptor, signature, install-pin, device/inode, and state snapshot checks passed. The CLI itself validates GUI-session availability before inspecting the bundle.

The command must use a one-command environment assignment with `TMPDIR` equal to the exact canonical scratch root used by the fixture, for example `TMPDIR="$scratch" "$installed/Contents/Helpers/roost" service disposable login-preflight "$installed" "$state" --expected-uid "$effective_uid" --expected-home "$effective_home"`. This satisfies the disposable inspector's temporary-root checks without changing the caller's global environment.

### Scoped preflight attempt

After the independent context review authorized one read-only invocation, the exact bundled CLI was run once with a one-command `TMPDIR` assignment to the canonical private fixture root. It exited `1` after `0.542` seconds with `roost: signature tool output exceeded limit`. The error text is shared by every captured child-process stream and does not identify codesign. The first unresolved operation is account-context validation, which runs before bundle inspection. The likely cause is output from `launchctl print gui/<uid>` exceeding the captured-output bound; this is a source-based hypothesis, not proven by inspecting the GUI-domain listing. The attempt returned no typed registration, launchd, daemon-owner, lock, IPC, custody, or operation status. Do not infer label absence or clear custody from this failure.

The full raw output remains in owner-local mode-`0600` evidence. Immediately after the invocation, the same account, app/helper/CLI/daemon signatures, bundle manifest, descriptor, install record and device/inode pins, state entry names/modes/sizes/digests all revalidated unchanged. The old fixture remains preserved and must not be retried.

### Corrective implementation authorized by follow-up review

The GUI-domain existence probe now uses the bounded status-only process runner, which sends stdin/stdout/stderr to null and preserves the existing timeout/kill/reap behavior. It does not collect or parse the personal GUI-domain listing. Parsed outputs retain the existing 64 KiB cap and fail-closed overflow handling. Preflight errors identify a bounded stage (account membership, GUI-session availability, signature, manifest, exact Service Management/launchd label, or fixture custody) without echoing underlying paths or raw child output. A nonzero domain probe reports unavailable; spawn/timeout failures report an incomplete observation, so neither is treated as successful absence.

Focused service tests passed 74/74, including large status-only output, nonzero/unavailable/timeout, generic stage-only errors, and parsed-output overflow refusal. The locked four-thread workspace suite was run; `real_daemon_recovery_waits_for_scheduler_group_and_honors_saved_stop` failed once at `worker_ipc.rs:1312` with `process slot could not be reserved`. Its isolated rerun passed 1/1. This remains an intermittent Issue #7 reliability observation, not a root-cause finding or waiver. Strict locked workspace Clippy, formatting, diff checks and script syntax passed. The full workspace run also emitted one generic process-metrics warning and one generic alert-evaluation warning; neither is attributed by this run.

## Corrected fixture prepared for independent context review

The prepare-only harness built and pinned a new, version-matched fixture from exact source revision `327d208c8c7acfcbdd3c0459162f92fd5c9f0af0`. The previous fixture from the failed one-shot preflight remains preserved and was not retried.

- arm64 macOS 26.6.2; ordinary current account, real/effective UID `501/501`, GID `20/20`; admin membership recorded separately; no privilege-elevation environment; the current GUI domain availability check succeeded.
- App ID: `dev.roost.m6.disposable.38e89189-6e2f-409b-b366-18c567ceb660`.
- Helper ID: `dev.roost.m6.disposable.notifications.38e89189-6e2f-409b-b366-18c567ceb660`.
- Exact unique test label: `dev.roost.m6.disposable.38e89189-6e2f-409b-b366-18c567ceb660.daemon`.
- Manifest fingerprint: `803d3e33e7fca941c58e04ccea23f4892820a7f6e9b718a2c06071a6503f041b`.
- Descriptor SHA-256: `cee158a1e82e2989582f6921b92b625468b6eaaef09def3169433a9aec31afbe`.
- Install-record SHA-256: `0b7a094c27bc84dfb53c48dfc8a4c2d9710ef99774d783f91248613449d64551`.
- App / CLI / daemon / helper ad-hoc CDHashes: `2e37a3ece0bf07b4f636ad6739c8e158c7420ea6` / `947f2c2e0cc439a64ca28ccb4ed5de19778722f6` / `799294757974b4d7374936663b04cf3c6d3eb079` / `daae996ce917c880d8bed01d1d18c360730f9136`.
- Install pins: bundle device/inode `16777234/116939915`; install-parent device/inode `16777234/116936576`; state device/inode `16777234/116936575`; install operation `1d4df7e8-3100-429d-88da-5425a2e9317c`.
- State root mode `0700`, UID 501. Its owner-owned `0600` entries: `daemon-registration.json` (106 bytes, `0714a777b209280e41fc0ba1d9a6ee5faeee3425631727593e3a90e111a27f20`); `disposable-install.json` (693 bytes, `0b7a094c27bc84dfb53c48dfc8a4c2d9710ef99774d783f91248613449d64551`); `service-maintenance.lock` (0 bytes, `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`); `service-operation-executor.lock` (0 bytes, `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`); `service-operation.json` (464 bytes, `4fe2764faec0de4ee6d9c02101fddc5f0a7fa3a3b208cb6b73858742a5d997dc`). Full local evidence remains mode `0600`.

The corrected command used a one-command `TMPDIR` assignment to the exact canonical private fixture root:

```sh
TMPDIR="$scratch" "$installed/Contents/Helpers/roost" service disposable login-preflight "$installed" "$state" --expected-uid 501 --expected-home "$expected_home"
```

The independent reviewer accepted this exact fixture for one read-only invocation after immediate revalidation. Revalidation confirmed the expected real/effective UID/GID and home, `issetugid() == 0`, available current GUI session, private non-symlink fixture roots and parents, exact signed code identities, manifest/descriptor/install hashes, device/inode pins, and all five baseline state entries. The bundled CLI was invoked exactly once and exited 0 in 0.930 seconds.

The redacted typed result was: account IDs/home matched, elevated `false`, GUI available, admin membership `true`, macOS 26.6.2; registration `not_found` with provenance `never_requested`; exact launchd job `absent`; daemon owner `false`; singleton lock held `false`; IPC endpoint `false`; process custody clear `true`; unresolved operation `false`; login state `absent`; and `observations_clear_for_first_test` `true`. The returned app identity and manifest matched the reviewed fixture. These are read-only observations and authorize no registration or lifecycle action.

Immediately afterward, account context, signatures, manifest, descriptor, install digest and device/inode pins, and all five state entry names/modes/sizes/digests were unchanged. Both the earlier failed fixture and this fixture remain preserved. No service mutation, daemon start, registration, unregistration, or cleanup occurred. Full raw output and local paths remain only in owner-local mode-0600 evidence; the raw response SHA-256 is recorded there.

After the preflight, one uncontended exact-head locked four-thread workspace run was executed at PR head `1f0c645dcbdd7590b318fb063a48391ed4266ce2` with `cargo test --locked --workspace --features roost-cli/m6-disposable-controller -- --test-threads=4`. The run completed without a test failure. It emitted one generic process-metrics warning and one generic resource-alert-evaluation warning; both remain unattributed and are preserved in Issue #7. This is the single required follow-up run, not a waiver of the separate historical process-slot reservation failure. Focused service tests remain 74/74. No assertion, timeout, or retry policy was changed.

### Proposed next guarded native test and cleanup (not authorized or run)

For independent review, any later native mutation proposal is limited to this exact disposable bundle identifier, service label, and pinned state/install tree. It must start with a fresh read-only preflight and abort on any changed identity, state entry, registration, operation, owner, lock, IPC, custody, or process observation. If separately authorized by the owner, use the exact bundled CLI and one persisted operation UUID: enable/register only this exact LaunchAgent; verify the exact label and pinned daemon identity; exercise a bounded Start Session and graceful Stop Now only if the contract's exact ownership checks confirm this disposable service; then verify no worker, scheduler, guardian, daemon owner, lock, or IPC custody remains. Cleanup would be a separate deliberate disable/unregister followed by exact-fixture uninstall only after confirmed stopped custody, with post-state comparison. Any timeout, uncertain response, unexpected launchd state, or failed cleanup stops the sequence and preserves both fixtures and state for review. No unrelated service inventory, personal login setting, logout/login, forced termination, or automatic retry is in scope. The specific native cases, command sequence, and cleanup authority require independent review and explicit owner authorization before execution.

## References

- [Apple `SMAppService.register()`](https://developer.apple.com/documentation/servicemanagement/smappservice/register%28%29)
- [Apple `SMAppService.unregister()`](https://developer.apple.com/documentation/servicemanagement/smappservice/unregister%28%29?language=objc)
- [Apple `SMAppService.Status.requiresApproval`](https://developer.apple.com/documentation/servicemanagement/smappservicestatus/requiresapproval?language=objc)
- [Apple `SMAppService.Status.enabled`](https://developer.apple.com/documentation/servicemanagement/smappservicestatus/enabled)
- [Apple `SMAppService` overview and availability](https://developer.apple.com/documentation/servicemanagement/smappservice)
- [Accepted service-controller contract](milestone-6.1-service-controller.md)
- [Milestone implementation plan](milestone-5-plan.md)
