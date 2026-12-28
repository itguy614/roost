# Milestone 6.1 — Isolated native login-registration contract and test preparation

**Status:** Proposed contract for independent review. Native `SMAppService.register()` and `unregister()` calls remain hard-disabled. This document does not authorize changing a login item or testing against the personal account.

**Baseline:** PR #46 is merged at `0e5654e0dfc565e4c78b95f0c3b9d10c13daedad`. Its disposable service controller, maintenance/executor fences, operation records, ownership checks, read-only reconciliation, and login-mutation refusal are the implementation baseline.

## Goal and boundaries

Prepare a separately reviewable native registration slice for the integrated Roost application. The final product remains one version-matched `Roost.app` containing the GUI, daemon, CLI, and notification helper. The daemon remains independent of GUI lifetime. This work does not add a separate daemon installer, require Terminal for normal product use, use root privileges, change project worker/scheduler intent, or enable automatic crash recovery. GUI login is a separate preference and is not part of daemon-login consent.

The current slice is contract and test preparation only. It may add pure state-transition tests or read-only validation of a disposable fixture, but it must not call the registration or unregistration mutation APIs. A later implementation must keep the existing hard refusal intact until independent review accepts this contract and the exact disposable test context.

## Recommended state contract

Persist requested user intent independently from platform observation and process state. Do not infer consent from `SMAppService.status`, launchd presence, daemon presence, or project desired state.

| Dimension | Proposed values | Meaning |
|---|---|---|
| Durable daemon-login intent | `never_requested`, `enabled`, `disabled` | User preference. `enabled` is written only after deliberate consent is captured in the operation record. `disabled` is a deliberate preference, not merely an absent job. |
| Registration operation | `none`, `enable_pending`, `disable_pending`, `uncertain` | Durable operation UUID and last committed phase. Pending/uncertain blocks another registration mutation. |
| Service Management observation | `not_registered`, `enabled`, `requires_approval`, `not_found`, `unavailable`, `unknown` | Fresh platform observation, with observation time and typed error category. |
| Approval interpretation | `not_applicable`, `awaiting_approval`, `revoked_or_reapproval_required`, `denied`, `unknown` | Derived only when the platform result and durable prior operation make the distinction supportable. Never guess from `not_registered` alone. |
| Exact service/process observation | `absent`, `registered_not_running`, `running_verified`, `mismatch`, `unknown` | Exact launchd label, executable, process start identity, daemon owner record, singleton/guardian custody, and IPC identity are checked independently. |

Apple describes `.requiresApproval` as requiring user action, including approval that may have been revoked; the API status alone cannot distinguish first approval from revocation. Therefore use prior durable consent and operation history to label the situation, and use `unknown` where evidence is insufficient. `.enabled` means the service is registered/eligible; it is not proof that the daemon process is currently running. Keep raw platform errors and private paths out of user-visible state and logs; map them to a bounded typed error category.

Recommend a versioned durable login-preference record coordinated with the existing operation record. Persist the operation UUID, explicit consent, requested transition, source app identity, phase, and typed last observation before the first native effect. Update intent and operation atomically where they share the private state store. Never overwrite an established user intent with an observation such as `.notFound`, `.requiresApproval`, or temporary unavailability. A denial or revocation remains visible while requested intent is retained for deliberate user resolution. Schema migration must preserve current state and fail closed if intent cannot be interpreted.

The existing `RegistrationProvenance` record is useful operation evidence but is not by itself a durable desired-preference model. Do not reinterpret observed registration as preference or silently migrate old `Unknown`/`NotFound` observations to `never_requested`.

## Enable and session-to-login transition

Recommended initial contract: enabling login is a deliberate, serialized transition that requires a verified stopped daemon and confirmed worker, scheduler, guardian, singleton-lock, IPC, and exact launchd-job cleanup. Require the exact pinned installed app, bundle/service descriptor, code identity, unique expected label, private maintenance lease, operation-executor fence, and fresh cross-process observations. Keep each native effect bounded by the existing native-call deadline and persist its phase before invoking it.

When the session-only daemon is active, show an explicit sequence: **Stop Now**, verify cleanup, then **Enable daemon at login**. Stop Now preserves the current login preference and project desired configuration. Enabling login does not modify project desired state or start workers/schedulers as a controller side effect. The platform may start the registered LaunchAgent as a consequence of registration; this must be observed as a normal daemon start, with existing daemon policy and project intent authoritative. Do not permit overlapping session and registered service authorities.

This recommendation entails a possible service interruption during the transition. If approval is pending, denied, revoked, unavailable, or uncertain, leave the daemon stopped, preserve project desired state and durable preference/operation evidence, and report a recoverable state. Never start a session daemon as a workaround. Do not automatically retry `register()` after a timeout, denial, or uncertain response. First perform read-only reconciliation; another attempt requires a fresh explicit user action and a terminally reconciled prior operation.

For daemon start when login intent is enabled but the service is stopped, use only the exact registered LaunchAgent path and verified service identity. A direct session bootstrap is not an acceptable fallback. If the exact job is absent or the native status is not definitive, return a reconciliation-required/blocked result rather than inventing a second startup authority. Whether a verified `launchctl kickstart` is sufficient for a registered-but-stopped service, or whether an additional `SMAppService`-mediated rule is needed, should be confirmed in the native disposable test before the production start path is enabled.

## Stop Now, Disable Login, GUI Quit, and teardown

- **Stop Now** means gracefully stop the exact daemon service and daemon-owned workers/schedulers with existing custody checks. It preserves `enabled` login intent and registration. It never matches by process name or PID alone.
- **Disable Login** means explicit user consent to stop the exact service, verify all daemon-owned cleanup and custody release, then unregister the exact LaunchAgent. Apple documents that unregistering can terminate a running LaunchAgent, so it must not be called as a substitute for the daemon's graceful stop/cleanup protocol. Project desired configuration remains intact.
- **GUI Quit** releases all desktop subscriptions and GUI-owned resources. It does not stop the daemon, alter workers/schedulers, unregister the LaunchAgent, or stop the independent notification helper.
- **Uninstall** remains blocked until exact service registration is disabled or never requested, exact daemon/job/guardian custody is absent, helper shutdown is independently verified, and the pinned app identity is revalidated. Preserve user data and uncertain evidence.

Do not call unregister when registration identity is mismatched or custody is unknown. Do not use bootout, kill, or session bootstrap as a substitute for native registration state. Any ambiguous result is a persistent reconciliation state, not success.

## Native operation and recovery rules

Reuse PR #46's cross-process maintenance lock, executor fence, exact app/service identity, durable UUID and ordered phases. Reobserve identity and custody under the lease before each irreversible phase. Keep status inspection read-only and safe while a mutation runs. Bound outstanding native invocations and child processes; return explicit busy/timeout/uncertain outcomes without launching duplicate effects.

Before `register()` or `unregister()`, commit the original operation UUID, action, consent bit, app/descriptor fingerprint, phase, and evidence needed to reconcile. On response loss, do not issue a replacement UUID or replay the API call. Reconcile read-only from Service Management status, exact launchd job/program, daemon owner record, process start/executable identity, singleton and guardian leases, and typed IPC identity. Preserve the exact operation and evidence if any view disagrees. Only a fresh explicit user action after definitive reconciliation can begin a new operation.

Keep the standalone notification helper independent. Its status must not claim that macOS visibly presented a notification, and GUI Quit must not stop it. Do not add helper registration or identity changes in this slice.

## CLI and compatibility

The eventual CLI and GUI should use the same daemon-owned preference and service operation contracts; direct CLI calls into `SMAppService` from a checkout are prohibited. A bundled CLI may request a controller operation only from the exact verified app identity and through the same lock/phase record. Older daemon/CLI capability absence must produce an explicit unsupported/upgrade-required result; it must not fall back to unguarded native mutation.

Suggested eventual read surface is a service status operation that returns requested intent, registration observation, exact process observation, freshness, and pending operation state independently. Suggested enable/disable names and wire shapes are intentionally not fixed in this proposal; define them only with the later typed contract and CLI parity review. No IPC, CLI, or native mutation entry point is enabled by this document.

## Isolated native test context

The test must use a dedicated disposable macOS user account or an equivalent disposable VM whose login-item database is isolated from the owner's normal account. Use a unique test app bundle identifier, LaunchAgent label/plist name, state root, helper identity where applicable, and operation IDs. Do not use the fixed production identity, the personal home installation/state, or personal login settings. Do not request broad machine access. No such isolated test account/VM is established by this proposal, so real consent/deny/revoke tests remain blocked until the owner or test environment supplies and independently verifies the exact context.

Before any future mutation test, a read-only preflight should record and validate: disposable-context marker and effective UID/home; supported macOS version; app path and bundle identifier; signed code identity/designated requirement; exact bundled daemon and service descriptor; unique label; state directory ownership/mode; current Service Management result; exact launchd job/program; current daemon owner, IPC, singleton and guardian observations; and absence of conflicting test identities. The preflight must fail closed if any field points at a personal or fixed production identity. Environment variables alone are not proof of isolation. Capture redacted before/after native observations and retain fixtures after uncertain failures.

### Planned matrix after separate approval

| Scenario | Expected assertion |
|---|---|
| Fresh explicit enable consent | One operation UUID; requested intent and phase durable before effect; exact service identity observed; no duplicate session authority. |
| User denies or leaves approval pending | No session bootstrap; pending/denied state shown; no automatic retry; project intent and data preserved. |
| Revoke approval after prior enable | Distinguish reapproval-needed from first-time consent using durable history; no direct bootstrap. |
| Enabled but daemon stopped | Exact registered service start only; verify launchd, daemon, owner, process start identity, IPC and daemon instance; no second process. |
| Stop Now versus Disable Login | Stop Now preserves registration and login intent; Disable Login performs graceful cleanup before one exact unregister operation. |
| Native API timeout, denial, process interruption, or app quit during operation | Original operation remains; no replay; read-only reconciliation restores a truthful state; GUI quit itself changes no service state. |
| GUI/CLI contention | Same maintenance/executor serialization and explicit busy result; no duplicate native effect. |
| Subsequent login/logout cycle | Exact enabled service starts the bundled daemon; worker/scheduler desired-state behavior remains daemon-owned. |
| Teardown | Only exact test job/app removed after verified cleanup; helper and external user data preserved; no unrelated login item changes. |

Pure state-machine tests for every state/transition, stale operation, unknown native result, and duplicate request are appropriate before native test authorization. Native fixture tests must not be run until the exact isolated context and mutation contract have independent approval. Keep existing hard-disabled CLI refusals in place throughout proposal review.

## Risks, unresolved decisions, and recommendation

1. **Isolated environment availability is unresolved.** Recommendation: do not execute consent/registration tests on the personal account. The next decision needed is the exact dedicated account/VM and who can provision it.
2. **Registered-but-stopped start behavior needs native confirmation.** Recommendation: only start the exact registered job; if it cannot be safely addressed, return blocked/reconciliation-required and do not bootstrap a session service.
3. **Enable transition interruption is deliberate.** Recommendation: require Stop Now and verified cleanup before registration, with a clear warning that registration may start the daemon and approval failure can leave it stopped. No seamless authority handoff is promised.
4. **Service Management observations are not lifecycle truth.** Recommendation: expose user intent, registration, launchd, daemon/IPC, and custody as separate fields and fail closed on disagreement.

These are contract recommendations for independent review. No architectural expansion, production control, automatic restart policy, or resource-budget change is proposed.

## Verification boundaries and release tracking

This proposal-only change does not claim native login mutation, consent, denial/revocation, logout/login, production code identity, public signing/notarization, Intel, macOS 13, sleep/wake, or release verification. No test or assertion is changed here.

PR #46's one-time merge exception applies only to that exact PR and the baseline-reproduced SQLite-busy alert contention test. The Issue #7 reliability gate remains open and mandatory for release. Keep Issues #6/#7/#11 and all existing resource, accessibility, interaction, platform, distribution, and Milestone 6 release gates open. The accepted finite daemon crash-recovery policy remains deferred to its own slice.

## References

- [Apple `SMAppService.register()`](https://developer.apple.com/documentation/servicemanagement/smappservice/register%28%29)
- [Apple `SMAppService.unregister()`](https://developer.apple.com/documentation/servicemanagement/smappservice/unregister%28%29?language=objc)
- [Apple `SMAppService.Status.requiresApproval`](https://developer.apple.com/documentation/servicemanagement/smappservicestatus/requiresapproval?language=objc)
- [Apple `SMAppService.Status.enabled`](https://developer.apple.com/documentation/servicemanagement/smappservicestatus/enabled)
- [Apple `SMAppService` overview and availability](https://developer.apple.com/documentation/servicemanagement/smappservice)
- [Accepted service-controller contract](milestone-6.1-service-controller.md)
- [Milestone implementation plan](milestone-5-plan.md)
