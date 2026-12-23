# Windows Setup, UIA Helper, and Capture Isolation

> Справка адаптирована из [DeskDive](https://github.com/lymvista/DeskDive/tree/0baa3fe55e14b1707b11973ef3cca96ea41c6b5a/docs). Актуальная установка и проверенные возможности FreeDive описаны в [README](../README.md).

The inherited code targets Windows 10 and Windows 11 (`x86_64`) with a current-SID-locked Named Pipe IPC endpoint, DPI-aware layered HUD rendering, supervised out-of-process UI Automation (UIA) reads, and native URL launching.

## Suspended Job Object helper supervision (`src/subprocess/windows.rs`)

External evaluators, external surface adapters, and the out-of-process UIA helper run under a Windows Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`:

- Child processes start suspended, are assigned to the Job Object (`CreateJobObjectW` + `SetInformationJobObject` + `AssignProcessToJobObject`) before resuming, and run with a cleared environment allowlist.
- Closing or cancelling the supervisor terminates the entire job (`TerminateJobObject`), reaping both the leader process and any descendants holding stdout/stderr handles so pipe reads never hang.

## Out-of-process UIA semantic snapshot (`freedive.exe --freedive-uia-helper`)

To isolate COM/MTA stalls and protect sensitive fields, Windows semantic snapshots (`snapshot` and `focused_entry`) run inside a supervised helper invoked with `--freedive-uia-helper`:

- Reads properties via `windows` `0.62.2` `GetCurrentPropertyValueEx` and checks unsupported attributes with `CheckNotSupported` (no manual COM vtable offset arithmetic).
- Separates `Unavailable` (helper/query unsupported or failed) from `Protected` (confirmed password or sensitive field) so privacy protection persists rather than collapsing into generic missing data.
- Enforces `[privacy] excluded_apps` using native process/window identity; untitled windows participate in app-exclusion coverage checks (an empty title alone does not reject the window when identity resolves cleanly).
- Semantic snapshots use a `1.5 s` helper budget on Windows so a real UIA walk can finish: on a two-monitor Windows desktop an 89-node snapshot took `250-300 ms` end to end, longer than the `250 ms` budget used for stateless probes, so every semantic-only `desktop_observe` failed with `semantic_only unavailable`. Other platforms keep the `250 ms` bound.
- On Windows 10 Enterprise LTSC KVM (`19044`), live `FocusedEntry` and `Snapshot` queries against foreground `notepad.exe` returned the exact HWND, app name, PID, process lifetime, `protected: false`, and all 27 Notepad UIA nodes (`69.09 ms` end-to-end `FocusedEntry`, `72.53 ms` end-to-end `Snapshot`, working set `11,501,568 B`, peak working set `12,128,256 B` / `11.57 MiB`).

## Window geometry and exact-HWND focus checks

- **`DWMWA_EXTENDED_FRAME_BOUNDS` separation**: Visible window bounds read via `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)` (alongside `DWMWA_CLOAKED`) are exposed as separate visible metadata and never silently shift screenshot capture coordinates.
- **Exact-HWND foreground verification**: Foreground focus checks reconcile the exact window handle before admitting text entry or re-evaluating pending confirmation cards, preventing title-collision ambiguity across windows or multi-monitor setups.

## Capture exclusion and Hide fallback

- When Windows display affinity (`SetWindowDisplayAffinity` / `GetWindowDisplayAffinity`) is effective, optional `[ui] share_annotations = true` allows sharing only the separate non-interactive passive annotation layer. Pill, Panel, Canvas, Confirm, review previews, and `REC` remain strictly excluded.
- When `GetWindowDisplayAffinity` returns `0` (for example on virtual basic display adapters such as `Microsoft Basic Display Adapter` inside offline VMs), FreeDive refuses passive-layer sharing and falls back to hiding every HUD layer during capture.

## Native `open_url` (`ShellExecuteExW`)

`open_url` invokes `ShellExecuteExW` directly (`src/desktop/win32/launcher.rs`) instead of spawning a shell script, allowing clean launch and foreground activation of the registered default handler without shell quoting hazards.

## UTF-8 BOM preservation in `freedive connect`

Freehand requires UTF-8 without a BOM.

Windows PowerShell and editors frequently write JSON config files starting with a UTF-8 BOM (`EF BB BF`). `freedive connect` normalizes the BOM when parsing, updates only the FreeDive entry atomically, and restores the original BOM bytes on write.

## Native Win32 ACL private storage (`src/private_fs/windows.rs`)

FreeDive enforces private file and directory permissions directly through Win32 security descriptor APIs without spawning PowerShell:

- New directories use a protected `OICI` user-only DACL (`O:{user}D:P(A;OICI;GA;;;{user})`), while new files use a protected non-inheritable user-only DACL (`O:{user}D:P(A;;GA;;;{user})`).
- The daemon named pipe uses the same current-user-only DACL without granting `ALL APPLICATION PACKAGES`, so sandboxed AppContainer clients receive Win32 error `5` (`ERROR_ACCESS_DENIED`). CLI commands report transport `PermissionDenied` as `permission_denied` with exit code `5` (`blocked`) rather than `unavailable` (`4`); run `freedive mcp` and daemon CLI commands in the regular Medium-integrity user session outside AppContainer sandboxes.
- Credential files remain strict (`TokenUser`-only protected DACL, single link, no reparse point).
- Existing logs, telemetry ledgers, and memory files created by earlier releases with inherited DACLs upgrade cleanly in place on opt-in open, including populated legacy directories (preserving child access via `OICI` propagation) and elevated Administrator tokens whose default object owner is `TokenOwner` (migrated to `TokenUser` only after checking identity, link count, reparse status, and absence of explicit non-user allow ACEs). Already `TokenUser`-owned files and directories upgrade without requesting `WRITE_OWNER`.

## Annotation accessibility boundaries

Passive overlay annotations are visual-only by default. See [`ACCESSIBILITY.md`](../ACCESSIBILITY.md) for current screen-reader limits on Windows. Live MSAA live-region delivery probing confirmed event delivery without stealing window activation (`73.26 ms` Russian, `101.89 ms` English), while end-to-end NVDA speech output remains untested in offline automation.
