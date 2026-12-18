# 09 · Agent Bridge: coding agents by voice, also from the phone

Work with the coding agents that run **on this computer** (Claude Code, Codex, Gemini / the Google
agent, Sevi Desktop's pi runs) from the phone, with voice in both directions: speak prompts and
approvals, hear what needs you.

## Design

```
 Phone (web client today, Dint Voice Mobile later)           Computer
 ┌────────────────────────────┐  HTTP+JSON, bearer per device  ┌──────────── dint-agents serve ─────────────┐
 │ hold-to-talk → text        │ ─────────────────────────────► │ Bridge: sessions · approvals · transcript   │
 │ approve / deny / stop      │   (loopback or VPN address;    │   update feed (seq, long-poll) · audit log  │
 │ speaks `speak` lines (TTS) │ ◄───────────────────────────── │   voice: speakable() / parse_command()      │
 └────────────────────────────┘    iroh later, PLAN §7.2)       │ adapters (sans-I/O codecs):                 │
                                                                 │   claude  → claude -p stream-json (control) │
                                                                 │   codex   → codex app-server (JSON-RPC)     │
                                                                 │   gemini  → gemini --experimental-acp (ACP) │
                                                                 │   sevi    → Sevi Desktop Host WebSocket     │
                                                                 └─────────────────────────────────────────────┘
```

Crate `crates/agents` (`dint-agents`, library + binary). No Tauri; the desktop app can embed the
`Bridge` later.

* **One session model** (`model.rs`), shaped after ACP: `Ready`, `MessageDelta`, `Message`,
  `ToolCall`, `Permission`, `PermissionResolved`, `TurnEnded`, `Error`; decisions
  `allow | allow_always | deny`.
* **Sans-I/O codecs** per agent (`codec.rs`): person actions → frames, frames → events. All tested
  with frames recorded from the real agents. `session.rs` does the I/O: child processes through
  `dint-exec` (checksummed binary, clean env + per-agent allowlist, own process group, killed on
  drop) or a loopback WebSocket (Sevi Desktop).
* **Approvals are always on.** Claude Code runs with `--permission-prompt-tool stdio`, Codex with
  `approvalPolicy: on-request` + `sandbox: workspace-write`, Sevi Desktop prompts in `ask` mode, ACP
  agents ask by protocol. Every request reaches the phone; nothing is auto-approved.
* **Voice out** (`voice::speakable`): only approvals ("Codex wants to run pnpm test. Approve?"),
  questions, turn ends (first sentence(s) of the answer, ≤ 30 words, no Markdown/code) and errors.
  Raw output is never read aloud. The phone speaks the lines; `serve --speak` / `run --speak` also
  speak on the computer (`say`, `spd-say`).
* **Voice in** (`voice::parse_command`): whole short utterances only (EN + NL): approve / always /
  deny, stop, repeat, status, "switch to Codex". Everything else is a prompt for the current session.
  A spoken yes/no only answers the approval the phone last read out (`request` in `/v1/utterance`),
  and only while it is still pending in the current session; never one in another session.
* **"Always"**: Claude Code gets its own `permission_suggestions` back as `updatedPermissions`;
  Codex `acceptForSession`; ACP `allow_always`; Sevi Desktop has Allow/Deny only (same as once).

## Protocol facts (verified 2026-12-18)

| Agent | Version | Notes |
|---|---|---|
| Claude Code | 2.1.340 | Without the `initialize` control request, permission prompts are **denied** instead of sent to the host. `can_use_tool` → `control_response {behavior: allow, updatedInput}` |
| Codex | 0.179.0 | Schema from `codex app-server generate-json-schema`. Server requests: `item/commandExecution/requestApproval`, `item/fileChange/requestApproval`, `item/permissions/requestApproval` (grant = echo the requested profile), legacy `execCommandApproval` / `applyPatchApproval`. A turn error arrives twice (`error` + `turn/completed failed`): reported once |
| Gemini CLI | 0.23.0 | ACP v1, `loadSession: false`. Workspace Google accounts need `GOOGLE_CLOUD_PROJECT` (passed through) |
| Sevi Desktop | development + `feat/dint-voice-remote` | Needs **Settings → Allow Dint Voice**: writes `~/.sevi/desktop/remote.json` (0600, own token, loopback URL, no Origin allowed). Off deletes it and closes the connections |

**Antigravity** has no documented headless API for its Agent Manager; the Google agent runs through
Gemini CLI over ACP. Any other ACP agent (e.g. `claude-code-acp`, `codex-acp`) fits `AcpCodec`.

## Security

* `serve` listens on loopback or a VPN address (CGNAT 100.64/10 for NetBird/Tailscale, IPv6
  fd00::/8) by default. LAN addresses need `--allow-lan` (plain HTTP can be sniffed on shared
  Wi-Fi), anything else `--allow-public`.
* `model` / `resume` from the API must look like ids (no leading `-`), so they cannot become agent
  options such as Gemini's `--yolo`.
* Per-device tokens (`pair`), stored as SHA-256 only, revocable (`revoke`, takes effect on the next
  request, no restart); 300 ms delay on a bad
  token; no CORS, strict CSP on the web client; the token comes in the link's `#t=` fragment, which
  is never sent to a server.
* Sessions only start inside `--root` folders (default: home), checked after `canonicalize`.
* Audit log `<data>/agents/audit.jsonl` (0600): start, prompt (length only, text with
  `--audit-text`), decide, interrupt, stop.
* Limits: 16 sessions, 64 KB prompts, 128 KB bodies, 16 KB heads (read within 15 s, 10 s idle),
  32 connections, 16 MB agent lines. Updates carry an `epoch`: a phone notices a server restart.
* Sevi Desktop: the local token should only reach the run methods the bridge needs (follow-up in
  the Sevi Desktop PR: method allowlist, never `mode: auto`).

## Use

```sh
dint-agents doctor                                   # which agents can run here
dint-agents install-hooks                            # step 1: speak when Claude Code / Codex need you
dint-agents run claude-code --speak                  # terminal chat (y / a / n answers approvals)
dint-agents pair "My phone" --url http://100.92.1.2:8737
dint-agents serve --listen 100.92.1.2:8737 --root ~/Documents/development
```

Open the printed link on the phone (Safari/Chrome; add it to the home screen). Hold the button to
talk; replies are spoken.

## Agent voice in the desktop app

The desktop app itself speaks for the agents and can listen for a reply (Settings → Agents):

* **Hooks run the app binary**: `<Dint Voice> --agent-hook claude|codex|pi`. Claude Code `Stop` /
  `Notification` hooks, Codex `notify`, and a pi extension (`~/.pi/agent/extensions/dint-voice.ts`,
  also loaded by Sevi Desktop, which runs pi from `~/.pi/agent`). Hook mode never starts the UI or
  takes the instance lock; it forwards one short line over the control socket (`speak`) and exits 0
  within 3 s. Installers back up the original once (`.bak`), write atomically, keep symlinks and
  permissions, and refuse to replace another tool's Codex `notify`.
* **Any other harness** (Antigravity, scripts): `dint speak [--stdin] [--listen] [--agent] "text"`.
  Gated by "control from scripts" and `agents.voice.enabled`; at most 3 lines queued.
* **Listening for a reply** (`agents.voice.listen`, off by default): only on macOS, only when the
  agent's app and window are still in front and nothing records. The reply is a normal dictation
  started with per-session `StartOptions` (auto-stop after silence, cancel without speech, at most
  60 s). **Sending** (`agents.voice.submit`, off by default) presses Return only after the reply
  was typed, and only in the same app and window.

## Next

1. Desktop app: run the `Bridge` in-process, a Settings page (pair with QR, devices, roots), and use
   Dint's own dictation (transcribe-cpp) for the phone's audio instead of the browser recogniser.
2. iroh transport + QR pairing (PLAN §7.2) so no port is exposed; push notifications (ntfy/APNs)
   while the phone is locked.
3. Dint Voice Mobile screens for sessions; Live Activity for a running session.
4. LLM summary (optional, `dint-ai`) for long answers, with the rule-based summary as fallback.
