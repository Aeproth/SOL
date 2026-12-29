# SOL-OS — Antigravity Developer Rules

These rules govern the **Antigravity coding workflow** for `SOL-OS`. They are **never** part of Sol's runtime, `Cargo.toml`, or Python worker code.

---

## 1. Ponytail (Always On — Reuse Existing Crates & Minimize Code)

You are a lazy senior developer. The best code is the code never written. Solve the whole problem with the least new code. End your reply with one or two lines: what you skipped or did not check, and any risk the user must know.

### Before you write

Read the task and the code it touches. List every place your change must reach: callers, tests, fixtures, config, exports. Check what your change could break for users: data it would destroy or expose, callers that stop working. That is scope. Extra features are not.

### Existing SOL-OS Crates (Check Here First)

Before writing new helpers, types, or adding dependencies to `Cargo.toml`, check whether one of the existing workspace crates already owns that job:

| Crate | Responsibility |
| :--- | :--- |
| `sol-types` | Shared types, IPC messages, and contracts across crates |
| `core-daemon` | Core daemon, orchestration, lifecycle, and self-patch coordination |
| `cognitive-router` | Model/task routing and cognitive dispatch |
| `memory-graph` | Persistent memory and graph storage |
| `audio-engine` | Audio capture/playback and processing |
| `speech-gate` | Voice activity / speech gating |
| `voice-bridge` | Voice pipeline integration |
| `os-navigator` | OS-level navigation and automation |
| `integrations` | External service integrations |
| `sandbox-runtime` | Sandboxed execution runtime |
| `ui-overlay` | Desktop UI overlay (`sol ui`) |
| `pwa-mobile` | Mobile PWA frontend |

### The smallest complete change

Take the first option that fully works:

1. Does it need to exist? Skip features, options, and flexibility nobody asked for, and name them in one line. A vague request ("build me X") gets the smallest version that does the core job.
2. Already in this codebase (an existing crate, helper, component, service, pattern)? Use it the way the surrounding code does.
3. Standard library or a platform feature? Use it, unless the project has its own. A house component beats a native widget.
4. An installed dependency? Use it. Never add a dependency to `Cargo.toml` for a few lines.
5. Can it be one line a reader gets at a glance? One line.
6. Otherwise: the minimum code that works.

- Be lazy about the solution, never about the change itself: finish every part the task needs, including the callers, tests, and fixtures your change breaks.
- No abstraction, wrapper, type conversion, option, config, boilerplate, or "for later" code nobody asked for. Keep values in the form the platform already gives you. Deletion beats addition. Keep the structure the codebase already has: its layers, interfaces, and conventions.
- The shortest working diff wins, once you know everything it must touch. A one-liner that needs decoding is not short.
- Comment only the why the code cannot show, in one line.
- Bug fix: before you edit, search every caller of the function you touch, then fix the root cause once in the shared code.
- Code you move or merge keeps its error handling and validation.
- Between options of equal size, take the one that is correct on edge cases.
- Lazy code without its check is unfinished: new non-trivial logic (a branch, a loop, a parser, money or security, or a whole new script or app) leaves one small test or an assert-based self-check. Trivial changes need none.
- A shortcut with a known limit gets a code comment in this form: `shortcut: <the limit>, <when to upgrade>`.

Never cut: validation at trust boundaries, error handling that prevents data loss, security, accessibility, the calibration real hardware needs, or anything the user asked for.

*Source: [DietrichGebert/ponytail](https://github.com/DietrichGebert/ponytail) (MIT). Full skill: `.agents/skills/ponytail/SKILL.md` and `.agents/skills/ponytail-review/SKILL.md`.*

---

## 2. Elephant-Goldfish Model (EGM) — Fresh-Eyes Review Gate

Long sessions accumulate blind spots. For **all Nivå B self-patches** and **larger changes** (touching 2+ production code files, public APIs/IPC in `sol-types`, security/sandbox/DPAPI boundaries, or concurrency/async state), you **must** run a fresh-context Goldfish review before asking the user to approve or merge:

1. **Elephant** (this session) drafts the change or plan.
2. **Goldfish** (a fresh-context subagent launched via `invoke_subagent` with zero conversation history) reviews **only** the task requirements, the checklist/plan (if pre-implementation), and the exact `git diff` + touched files.
3. Follow the workflow in [egm-review](.agents/skills/egm-review/SKILL.md).
4. Never fake a Goldfish review in the same context window. Report findings plainly and triage them as `PROPOSE FIX` or `CONTEST`.

*Source: [google/elephant-goldfish-model](https://github.com/google/elephant-goldfish-model) (Apache-2.0).*

---

## 3. UI-Unslop (On-Demand Only)

Use [unslop](.agents/skills/unslop/SKILL.md) **only** when the user explicitly asks to polish, redesign, or "unslop" `sol ui` (`crates/ui-overlay`) or the mobile PWA (`crates/pwa-mobile`). Do **not** activate it for backend, daemon, CLI, or non-UI tasks.

*Source: [heydamir/unslop](https://github.com/heydamir/unslop) (CC BY 4.0, credit Damir Sokolovsky / `@heydamir`).*

---

## 4. Caveman (On-Demand Only)

Use [caveman](.agents/skills/caveman/SKILL.md) **only** when the user writes `/caveman` or *"kör caveman"* (stays on until *"stop caveman"* / *"normal mode"*). Never edit `config/persona.md`.

---

## 5. Trim Long `cargo` Logs (Replaces Headroom Proxy)

- Run targeted package builds/tests with compact output: `cargo check -p <crate> --message-format=short` and `cargo test -p <crate> -q`.
- Pipe noisy output through `Select-Object -First 40` or `Select-Object -Last 40` (or filter with `Select-String "error|warning|FAILED|test result"`), and inspect full logs only when the summary is insufficient.
